use std::{
    net::{IpAddr, Ipv4Addr},
    sync::{Arc, RwLock},
};

use instant_acme::{
    Account, AuthorizationStatus, ChallengeType, Error, Identifier, NewAccount, NewOrder, Order,
    OrderStatus, RetryPolicy,
};
use rcgen::{CertificateParams, CustomExtension, DistinguishedName, KeyPair, SanType};
use rustls::{
    crypto::ring::sign::any_supported_type, pki_types::PrivatePkcs8KeyDer, sign::CertifiedKey,
};
use url::Url;

use super::tls::CertFailure;

pub(super) fn reverse_name(ip: Ipv4Addr) -> String {
    let [a, b, c, d] = ip.octets();
    format!("{d}.{c}.{b}.{a}.in-addr.arpa")
}

pub(super) fn challenge_key(ip: Ipv4Addr, digest: &[u8]) -> anyhow::Result<Arc<CertifiedKey>> {
    anyhow::ensure!(digest.len() == 32, "Expected a SHA-256 challenge digest");
    let mut params = CertificateParams::default();
    params.subject_alt_names = vec![SanType::IpAddress(IpAddr::V4(ip))];
    params.custom_extensions = vec![CustomExtension::new_acme_identifier(digest)];
    let key = KeyPair::generate()?;
    let cert = params.self_signed(&key)?;
    let signing_key = any_supported_type(&PrivatePkcs8KeyDer::from(key.serialize_der()).into())?;
    Ok(Arc::new(CertifiedKey::new(
        vec![cert.der().clone()],
        signing_key,
    )))
}

pub(super) fn classify(error: &Error) -> CertFailure {
    let kind = match error {
        Error::Api(problem) => problem
            .r#type
            .as_deref()
            .and_then(|kind| kind.strip_prefix("urn:ietf:params:acme:error:")),
        _ => None,
    };
    match kind {
        Some("rateLimited") => CertFailure::RateLimited,
        Some("connection" | "tls" | "unauthorized" | "dns") => CertFailure::Unreachable,
        _ => CertFailure::Other("Không cấp được chứng chỉ HTTPS.".into()),
    }
}

#[derive(Default)]
pub(super) struct ChallengeSlot(RwLock<Option<(String, Arc<CertifiedKey>)>>);

impl ChallengeSlot {
    pub(super) fn set(&self, sni: String, key: Arc<CertifiedKey>) {
        *self.0.write().unwrap() = Some((sni, key));
    }

    pub(super) fn clear(&self) {
        *self.0.write().unwrap() = None;
    }

    pub(super) fn get(&self, sni: &str) -> Option<Arc<CertifiedKey>> {
        self.0
            .read()
            .unwrap()
            .as_ref()
            .and_then(|(name, key)| (name == sni).then(|| key.clone()))
    }
}

// The listener worker runs one order at a time per challenge slot.
pub(super) async fn order(
    account: &Account,
    ip: Ipv4Addr,
    slot: &ChallengeSlot,
) -> Result<String, CertFailure> {
    let mut order = account
        .new_order(&NewOrder::new(&[Identifier::Ip(IpAddr::V4(ip))]).profile("shortlived"))
        .await
        .map_err(|err| classify(&err))?;
    let retries = RetryPolicy::new();
    {
        // Remove the challenge even if validation fails or the worker is cancelled.
        struct ClearChallenge<'a>(&'a ChallengeSlot);
        impl Drop for ClearChallenge<'_> {
            fn drop(&mut self) {
                self.0.clear();
            }
        }
        let _cleanup = ClearChallenge(slot);
        check_order(&mut order, Ok(()))?;
        let mut authorizations = order.authorizations();
        while let Some(auth) = authorizations.next().await {
            let mut auth = auth.map_err(|err| classify(&err))?;
            match auth.status {
                AuthorizationStatus::Valid => continue,
                AuthorizationStatus::Pending => {}
                _ => return Err(CertFailure::Unreachable),
            }
            let mut challenge = auth
                .challenge(ChallengeType::TlsAlpn01)
                .ok_or_else(|| classify(&Error::Unsupported("TLS-ALPN-01")))?;
            let key = challenge_key(ip, challenge.key_authorization().digest().as_ref())
                .map_err(|err| classify(&Error::Other(err.into())))?;
            slot.set(reverse_name(ip), key);
            challenge.set_ready().await.map_err(|err| classify(&err))?;
        }
        let ready = order.poll_ready(&retries).await;
        check_order(&mut order, ready)?;
    }

    let mut params = CertificateParams::default();
    params.distinguished_name = DistinguishedName::new();
    params.subject_alt_names = vec![SanType::IpAddress(IpAddr::V4(ip))];
    let key = KeyPair::generate().map_err(|err| classify(&Error::Other(Box::new(err))))?;
    let csr = params
        .serialize_request(&key)
        .map_err(|err| classify(&Error::Other(Box::new(err))))?;
    let finalized = order.finalize_csr(csr.der()).await;
    check_order(&mut order, finalized)?;
    let issued = order.poll_certificate(&retries).await;
    let chain = check_order(&mut order, issued)?;
    Ok(key.serialize_pem() + &chain)
}

fn check_order<T>(order: &mut Order, result: Result<T, Error>) -> Result<T, CertFailure> {
    if order.state().status == OrderStatus::Invalid {
        return Err(CertFailure::Unreachable);
    }
    result.map_err(|err| classify(&err))
}

pub(super) async fn account(
    directory: &Url,
    saved: Option<&[u8]>,
    #[cfg(test)] root: Option<&std::path::Path>,
) -> anyhow::Result<(Account, Option<Vec<u8>>)> {
    #[cfg(test)]
    let builder = match root {
        Some(root) => Account::builder_with_root(root)?,
        None => Account::builder()?,
    };
    #[cfg(not(test))]
    let builder = Account::builder()?;

    // The caller scopes cached credentials to the directory; they carry its URL.
    if let Some(credentials) = saved.and_then(|bytes| serde_json::from_slice(bytes).ok()) {
        return Ok((builder.from_credentials(credentials).await?, None));
    }
    let (account, credentials) = builder
        .create(
            &NewAccount {
                contact: &[],
                terms_of_service_agreed: true,
                only_return_existing: false,
            },
            directory.to_string(),
            None,
        )
        .await?;
    Ok((account, Some(serde_json::to_vec(&credentials)?)))
}

#[cfg(test)]
mod tests {
    use std::{net::Ipv4Addr, sync::Arc};

    use instant_acme::{Error, Problem};
    use x509_parser::{extensions::GeneralName, parse_x509_certificate};

    use super::{challenge_key, classify, reverse_name, ChallengeSlot};
    use crate::services::sharing::tls::CertFailure;

    const IP: Ipv4Addr = Ipv4Addr::new(1, 2, 3, 4);
    const SNI: &str = "4.3.2.1.in-addr.arpa";

    #[test]
    fn reverse_name_follows_rfc8738() {
        assert_eq!(reverse_name(IP), SNI);
    }

    #[test]
    fn challenge_key_carries_ip_san_and_critical_acme_identifier() {
        let digest = [0xab; 32];
        let key = challenge_key(IP, &digest).unwrap();
        let (_, cert) = parse_x509_certificate(&key.cert[0]).unwrap();
        let san = cert.subject_alternative_name().unwrap().unwrap();
        assert_eq!(
            san.value.general_names,
            [GeneralName::IPAddress(&[1, 2, 3, 4])]
        );

        let identifier = cert
            .extensions()
            .iter()
            .find(|ext| ext.oid.to_id_string() == "1.3.6.1.5.5.7.1.31")
            .unwrap();
        assert!(identifier.critical);
        assert_eq!(
            identifier.value,
            [&[0x04, 0x20], digest.as_slice()].concat()
        );
    }

    #[test]
    fn classify_maps_problem_types() {
        let ca_detail = "CA-supplied diagnostic";
        let problem = |kind| {
            Error::Api(Problem {
                r#type: Some(format!("urn:ietf:params:acme:error:{kind}")),
                detail: Some(ca_detail.into()),
                status: None,
                subproblems: Vec::new(),
            })
        };

        assert!(matches!(
            classify(&problem("rateLimited")),
            CertFailure::RateLimited
        ));
        for kind in ["connection", "tls", "unauthorized"] {
            assert!(
                matches!(classify(&problem(kind)), CertFailure::Unreachable),
                "{kind}"
            );
        }
        assert!(matches!(
            classify(&problem("serverInternal")),
            CertFailure::Other(message) if message == "Không cấp được chứng chỉ HTTPS."
        ));
    }

    #[test]
    fn challenge_slot_matches_exact_sni_only() {
        let slot = ChallengeSlot::default();
        assert!(slot.get(SNI).is_none());
        let key = challenge_key(IP, &[0; 32]).unwrap();
        slot.set(SNI.into(), key.clone());
        assert!(Arc::ptr_eq(&key, &slot.get(SNI).unwrap()));
        for other in [
            "",
            "1.2.3.4",
            "4.3.2.1.IN-ADDR.ARPA",
            "4.3.2.1.in-addr.arpa.",
        ] {
            assert!(slot.get(other).is_none(), "{other:?}");
        }
        slot.clear();
        assert!(slot.get(SNI).is_none());
    }
}
