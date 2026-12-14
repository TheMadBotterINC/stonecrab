//! Endpoint and temporary application identity for shared OPC UA interop tests.
//! Existing open62541 runs do not need to set a peer selector.

use std::path::PathBuf;

use super::pki::Scratch;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Peer {
    Open62541,
    Asyncua,
}

impl Peer {
    pub(super) fn selected() -> Self {
        match std::env::var("STONECRAB_INTEROP_OPCUA_PEER").as_deref() {
            Err(std::env::VarError::NotPresent) | Ok("open62541") => Self::Open62541,
            Ok("asyncua") => Self::Asyncua,
            _ => panic!("expected STONECRAB_INTEROP_OPCUA_PEER to be open62541 or asyncua"),
        }
    }

    fn setting(self, suffix: &str) -> String {
        let prefix = match self {
            Self::Open62541 => "STONECRAB_INTEROP_OPEN62541",
            Self::Asyncua => "STONECRAB_INTEROP_ASYNCUA",
        };
        let name = format!("{prefix}{suffix}");
        std::env::var(&name).unwrap_or_else(|_| panic!("missing {name}"))
    }

    pub(super) fn uri(self) -> String {
        self.setting("")
    }

    pub(super) fn password(self) -> String {
        let path = match self {
            Self::Open62541 => PathBuf::from(self.setting("_PKI_DIR")).join("user-password"),
            Self::Asyncua => PathBuf::from(self.setting("_PASSWORD_FILE")),
        };
        std::fs::read_to_string(path).expect("read the temporary user password")
    }

    // Stock asyncua advertises a None username token policy inside an
    // encrypted channel. Keep the explicit opt-in local to that one case.
    pub(super) fn token_uri(self, uri: &str, credentials: &crate::Credentials) -> String {
        if self == Self::Asyncua
            && uri.contains("&message-security=SIGN_ENCRYPT&")
            && matches!(
                credentials.identity(),
                crate::CredentialIdentity::UserNamePassword
            )
        {
            format!("{uri}&allow-insecure-credentials=true")
        } else {
            uri.to_owned()
        }
    }

    pub(super) fn application(self, name: &str) -> Application {
        let mut base = self.uri();
        if let Some(query) = base.find('?') {
            base.truncate(query);
        }
        let pki = PathBuf::from(self.setting("_PKI_DIR"));
        let mut pem = std::fs::read_to_string(pki.join(format!("{name}.cert.pem"))).unwrap();
        pem.push_str(&std::fs::read_to_string(pki.join(format!("{name}.key.pem"))).unwrap());
        let scratch = Scratch::new();
        let key = scratch.write("application.pem", &pem);
        Application {
            base,
            pki,
            key,
            _scratch: scratch,
        }
    }
}

/// Keep the combined application PEM alive for every handshake in the test.
pub(super) struct Application {
    base: String,
    pub(super) pki: PathBuf,
    key: PathBuf,
    _scratch: Scratch,
}

impl Application {
    pub(super) fn uri(&self, policy: &str, mode: &str, discovery: bool) -> String {
        format!(
            "{}?security-policy={policy}&message-security={mode}&discovery={discovery}&tls.keystore={}&server-certificate-file={}",
            self.base,
            self.key.display(),
            self.pki.join("server.cert.der").display()
        )
    }
}

#[tokio::test]
#[ignore = "requires the open62541 or asyncua interop harness"]
async fn opcua_interop_rejects_an_untrusted_application_certificate() {
    use super::OpcuaDriver;
    use super::codec::StatusCode;
    use super::service::service_status;
    use crate::{Driver, ErrorKind};

    let peer = Peer::selected();
    let driver = OpcuaDriver::new();
    let config = |application: &Application| {
        driver
            .parse_config(&application.uri("Basic256Sha256", "SIGN_ENCRYPT", false))
            .unwrap()
    };
    // Keep the server pin, security mode and anonymous user fixed.
    let trusted = peer.application("client");
    let connection = driver.connect(config(&trusted)).await.unwrap();
    connection.close().await.unwrap();

    let untrusted = peer.application("untrusted");
    let error = driver
        .connect(config(&untrusted))
        .await
        .err()
        .expect("untrusted application must be refused");
    assert_eq!(error.kind(), ErrorKind::DeviceException, "{error}");
    let expected = match peer {
        Peer::Asyncua => 0x801A_0000, // BadCertificateUntrusted at CreateSession
        Peer::Open62541 => 0x8013_0000, // BadSecurityChecksFailed at OpenSecureChannel
    };
    assert_eq!(
        service_status(&error),
        Some(StatusCode(expected)),
        "{error}"
    );
}
