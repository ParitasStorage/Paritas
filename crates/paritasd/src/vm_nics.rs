//! A machine's network cards: which network each is on, through which of
//! the server's interfaces and which VLAN, and what kind of card the
//! machine sees.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// The most cards a machine is given.
pub const MOST: usize = 8;

/// The network a card is on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VmNetwork {
    /// The local network, with its own address there.
    #[default]
    Lan,
    /// The private one behind the server.
    Private,
}

impl VmNetwork {
    /// Its name, as in the settings.
    pub fn name(self) -> &'static str {
        match self {
            VmNetwork::Lan => "lan",
            VmNetwork::Private => "private",
        }
    }
}

/// The card a machine sees.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NicModel {
    /// The fast one, which needs drivers: Linux has them, Windows once its
    /// guest tools are installed.
    Virtio,
    /// An Intel gigabit card (82574L), which most systems know.
    Intel,
}

/// A network card.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VmNic {
    /// The network it is on.
    pub network: VmNetwork,
    /// On the local network: the server's interface it goes through; the
    /// one with the server's way out if `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interface: Option<String>,
    /// On the local network: the VLAN it is on, which the machine sees
    /// untagged; none if `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vlan: Option<u16>,
    /// On the local network: it is a trunk. The machine gets the tagged
    /// traffic of every VLAN, besides the untagged, and sorts it itself.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub trunk: bool,
    /// The card it sees; what suits its system if `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<NicModel>,
    /// Its MAC address; one is made up if empty.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub mac: String,
}

impl VmNic {
    /// A card on `network`, everything else as usual.
    pub fn on(network: VmNetwork) -> VmNic {
        VmNic {
            network,
            ..VmNic::default()
        }
    }

    /// Checks, and tidies, what can be without the system.
    pub fn check(&mut self) -> Result<(), String> {
        self.mac = self.mac.trim().to_ascii_lowercase();
        if !self.mac.is_empty() {
            check_mac(&self.mac)?;
        }
        if self.network == VmNetwork::Private
            && (self.interface.is_some() || self.vlan.is_some() || self.trunk)
        {
            return Err(
                "a card on the private network goes through no interface or VLAN of the server's"
                    .into(),
            );
        }
        if let Some(i) = &self.interface {
            if i.starts_with('-') || crate::system::check_interface(i).is_err() {
                return Err(format!("{i:?} is not a network interface"));
            }
        }
        if let Some(id) = self.vlan {
            crate::system::check_vlan_id(id)?;
            if self.trunk {
                return Err("a card is on one VLAN, or a trunk of all: not both".into());
            }
        }
        Ok(())
    }

    /// Reads one as the command line takes it:
    /// `lan,interface=enp2s0,vlan=20,model=intel,mac=52:54:00:12:34:56`,
    /// `lan,trunk` or `private`.
    pub fn parse(words: &str) -> Result<VmNic, String> {
        let mut parts = words.split(',').map(str::trim);
        let mut nic = VmNic::on(match parts.next() {
            Some("lan") => VmNetwork::Lan,
            Some("private") => VmNetwork::Private,
            _ => return Err(format!("{words:?}: start with lan or private")),
        });
        for part in parts {
            match part.split_once('=').unwrap_or((part, "")) {
                ("interface", "auto") => nic.interface = None,
                ("interface", v) => nic.interface = Some(v.into()),
                ("vlan", v) => {
                    nic.vlan = Some(v.parse().map_err(|_| format!("{v:?} is not a VLAN's ID"))?);
                }
                ("trunk", "") => nic.trunk = true,
                ("model", "virtio") => nic.model = Some(NicModel::Virtio),
                ("model", "intel") => nic.model = Some(NicModel::Intel),
                ("mac", v) => nic.mac = v.into(),
                _ => {
                    return Err(format!(
                        "{part:?}: not one of interface=NAME, vlan=ID, trunk, \
                         model=virtio|intel, mac=ADDRESS"
                    ));
                }
            }
        }
        nic.check()?;
        Ok(nic)
    }

    /// Where it is, in words: `local network, VLAN 20`.
    pub fn words(&self) -> String {
        let mut words = match self.network {
            VmNetwork::Lan => "local network",
            VmNetwork::Private => "private network",
        }
        .to_string();
        if let Some(i) = &self.interface {
            words += &format!(" through {i}");
        }
        if let Some(id) = self.vlan {
            words += &format!(", VLAN {id}");
        }
        if self.trunk {
            words += ", trunk";
        }
        words
    }
}

/// Checks a card's MAC address: one card's (not a group's), in the usual
/// form.
fn check_mac(mac: &str) -> Result<(), String> {
    let bytes: Vec<u8> = mac
        .split(':')
        .filter(|p| p.len() == 2)
        .filter_map(|p| u8::from_str_radix(p, 16).ok())
        .collect();
    let ok = mac.len() == 17 && bytes.len() == 6 && bytes[0] & 1 == 0 && bytes != [0; 6];
    if ok {
        Ok(())
    } else {
        Err(format!(
            "{mac:?} is not a network card's MAC address, such as 52:54:00:12:34:56"
        ))
    }
}

/// A machine's settings as they are kept now, from those kept before it
/// could have several cards: `network` (`lan`, `private`, `both`, `none`),
/// `interface`, `mac_lan` and `mac_private`.
pub(crate) fn upgraded(mut kept: Value) -> Value {
    let Some(all) = kept.as_object_mut() else {
        return kept;
    };
    if all.contains_key("nics") {
        return kept;
    }
    let mut take = |key: &str| {
        all.remove(key)
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_default()
    };
    let (network, interface) = (take("network"), take("interface"));
    let (lan, private) = (take("mac_lan"), take("mac_private"));
    let mut nics = Vec::new();
    if matches!(network.as_str(), "" | "lan" | "both") {
        let mut nic = json!({"network": "lan", "mac": lan});
        if !interface.is_empty() {
            nic["interface"] = interface.into();
        }
        nics.push(nic);
    }
    if matches!(network.as_str(), "private" | "both") {
        nics.push(json!({"network": "private", "mac": private}));
    }
    all.insert("nics".into(), nics.into());
    kept
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_the_command_line() {
        let n = VmNic::parse("lan,interface=enp2s0,vlan=20,model=intel,mac=52:54:00:AB:cd:01");
        let n = n.unwrap();
        assert_eq!(
            (n.vlan, n.trunk, n.model),
            (Some(20), false, Some(NicModel::Intel))
        );
        assert_eq!(n.mac, "52:54:00:ab:cd:01");
        assert_eq!(n.words(), "local network through enp2s0, VLAN 20");
        assert_eq!(VmNic::parse("private"), Ok(VmNic::on(VmNetwork::Private)));
        assert_eq!(VmNic::parse("lan,interface=auto"), Ok(VmNic::default()));
        assert_eq!(
            VmNic::parse("lan,trunk").unwrap().words(),
            "local network, trunk"
        );
        for bad in [
            "",
            "both",
            "lan,vlan=0",
            "lan,vlan=4095",
            "lan,vlan=x",
            "lan,vlan=20,trunk",
            "lan,trunk=yes",
            "lan,interface=-d eth0",
            "lan,interface=",
            "private,vlan=20",
            "private,interface=enp2s0",
            "lan,mac=01:00:5e:00:00:01",
            "lan,mac=00:00:00:00:00:00",
            "lan,mac=52:54:00:00:00",
            "lan,mac=52:54:00:00:00:0g",
            "lan,colour=red",
        ] {
            assert!(VmNic::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn settings_from_before() {
        let now = upgraded(json!({
            "name": "web", "network": "both", "interface": "enp2s0",
            "mac_lan": "52:54:00:00:00:01", "mac_private": "52:54:00:00:00:02",
        }));
        assert_eq!(
            now,
            json!({"name": "web", "nics": [
                {"network": "lan", "interface": "enp2s0", "mac": "52:54:00:00:00:01"},
                {"network": "private", "mac": "52:54:00:00:00:02"},
            ]})
        );
        assert_eq!(upgraded(now.clone()), now);
        assert_eq!(upgraded(json!({"network": "none"})), json!({"nics": []}));
        assert_eq!(upgraded(json!(null)), json!(null));
    }
}
