//! Finding the other server: which of its addresses is really its own.
//!
//! An invitation has every address of the server that made it. Two homes often
//! use the same ones, 192.168.1.x: what answers there may be another device, or
//! this very server, if it takes copies in as well. So it is the one with the
//! certificate of the invitation that counts, not the first that answers.

use super::Invitation;
use super::receiving::CERTIFICATE_NAME;
use std::net::{IpAddr, SocketAddr, ToSocketAddrs};
use std::time::Duration;
use ureq::unversioned::resolver::{ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{DefaultConnector, NextTimeout};

/// How long one address may take to answer.
const PATIENCE: Duration = Duration::from_secs(5);

/// What tells whether the server of an invitation is at an address, and why
/// not.
pub(super) type Knows = fn(&Invitation, SocketAddr) -> Result<(), String>;

/// Said of an address where something else answers.
const ANOTHER: &str = "another server or device is there";

/// The address that is asked, whatever name is.
#[derive(Debug)]
struct At(SocketAddr);

impl Resolver for At {
    fn resolve(
        &self,
        _: &ureq::http::Uri,
        _: &ureq::config::Config,
        _: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        let mut found = self.empty();
        found.push(self.0);
        Ok(found)
    }
}

/// Whether what answers at `at` has the certificate of `server`, and with it
/// the name that is only there, as restic asks for it.
pub(super) fn is_there(server: &Invitation, at: SocketAddr) -> Result<(), String> {
    use ureq::tls::{Certificate, RootCerts, TlsConfig};
    let pem = server
        .certificate_pem()
        .ok_or("the certificate kept of it is damaged")?;
    let one = Certificate::from_pem(pem.as_bytes()).map_err(|e| e.to_string())?;
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(PATIENCE))
        .http_status_as_error(false)
        .max_redirects(0)
        .proxy(None)
        .tls_config(
            TlsConfig::builder()
                .root_certs(RootCerts::new_with_certs(&[one]))
                .build(),
        )
        .build();
    let agent = ureq::Agent::with_parts(config, DefaultConnector::new(), At(at));
    // Without the login, which is for that server alone: that it is refused is
    // answer enough.
    match agent
        .get(format!("https://{CERTIFICATE_NAME}:{}/", at.port()))
        .call()
    {
        Ok(_) => Ok(()),
        Err(e) if crate::notify::not_trusted(&e) => Err(ANOTHER.into()),
        Err(ureq::Error::Timeout(_)) => Err("no answer".into()),
        Err(ureq::Error::Io(e)) if e.kind() == std::io::ErrorKind::ConnectionRefused => {
            Err("nothing answers on its port".into())
        }
        Err(ureq::Error::Io(e)) => Err(e.kind().to_string()),
        Err(e) => Err(e.to_string()),
    }
}

/// The first of the addresses of `server` where `knows` finds it. All are asked
/// at once: those of a network that is not here take long to say nothing.
pub(super) fn find(server: &Invitation, knows: Knows) -> Result<IpAddr, String> {
    let ask = |a: &String| -> Result<IpAddr, String> {
        let found = (a.as_str(), server.port).to_socket_addrs();
        let mut why = "no such name".to_string();
        for at in found.map_err(|_| why.clone())? {
            match knows(server, at) {
                Ok(()) => return Ok(at.ip()),
                Err(e) => why = e,
            }
        }
        Err(why)
    };
    let answers: Vec<Result<IpAddr, String>> = std::thread::scope(|s| {
        let asked: Vec<_> = server
            .addresses
            .iter()
            .map(|a| s.spawn(move || ask(a)))
            .collect();
        let end = |t: std::thread::ScopedJoinHandle<'_, _>| t.join().expect("asks");
        asked.into_iter().map(end).collect()
    });
    // The first is the one of the home network, and tells the most.
    let mut why = String::from("it has none");
    let many = server.addresses.len();
    for (n, (a, answer)) in server.addresses.iter().zip(answers).enumerate() {
        match answer {
            Ok(at) => return Ok(at),
            Err(e) if n == 0 && many > 1 => why = format!("{a}, the first of {many}: {e}"),
            Err(e) if n == 0 => why = format!("{a}: {e}"),
            Err(_) => {}
        }
    }
    Err(format!(
        "{} is not reached on any of its addresses ({why}). Is it on, does it take copies in, and \
         are both servers in the same network, or in the same Tailscale network?",
        server.server
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn invitation(addresses: &[&str]) -> Invitation {
        Invitation {
            addresses: addresses.iter().map(|a| a.to_string()).collect(),
            ..super::super::tests::invitation()
        }
    }

    /// The first two are of a home with the same addresses as this one.
    fn knows(_: &Invitation, at: SocketAddr) -> Result<(), String> {
        match at.ip().to_string().as_str() {
            "192.0.2.7" => Err(ANOTHER.into()),
            "192.0.2.8" => Err("no answer".into()),
            _ => Ok(()),
        }
    }

    #[test]
    fn the_one_with_the_right_certificate_is_taken() {
        let i = invitation(&["192.0.2.7", "192.0.2.8", "198.51.100.4", "198.51.100.5"]);
        assert_eq!(
            find(&i, knows).unwrap(),
            "198.51.100.4".parse::<IpAddr>().unwrap()
        );
        let i = invitation(&["192.0.2.7", "192.0.2.8"]);
        let why = find(&i, knows).unwrap_err();
        assert!(
            why.contains("(192.0.2.7, the first of 2: another server or device is there)"),
            "{why}"
        );
    }

    #[test]
    fn nothing_there_and_something_else_there() {
        let i = invitation(&[]);
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let at = l.local_addr().unwrap();
        let other = std::thread::spawn(move || {
            use std::io::Write;
            let _ = l.accept().unwrap().0.write_all(b"SSH-2.0-other\r\n");
        });
        assert!(is_there(&i, at).is_err());
        other.join().unwrap();
        assert_eq!(is_there(&i, at).unwrap_err(), "nothing answers on its port");
    }

    /// For tools/vm-tests/mirror-test.sh: the real server, with the certificate
    /// that was made for it.
    #[test]
    #[ignore = "needs restic-rest-server, which mirror-test.sh starts"]
    fn the_real_server_is_known_by_its_certificate() {
        let var = |name| std::env::var(name).unwrap();
        let at: SocketAddr = var("MIRROR_TEST_AT").parse().unwrap();
        let pem = std::fs::read_to_string(var("MIRROR_TEST_CERTIFICATE")).unwrap();
        let der = super::super::receiving::der(&pem).unwrap();
        let right = Invitation::new("attic", vec!["127.0.0.1".into()], at.port(), &der);
        assert_eq!(is_there(&right, at), Ok(()));
        assert_eq!(find(&right, is_there), Ok(at.ip()));
        // With the certificate of another.
        assert_eq!(is_there(&invitation(&[]), at).unwrap_err(), ANOTHER);
    }
}
