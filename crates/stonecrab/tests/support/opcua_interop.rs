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
