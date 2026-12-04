use super::public_ip::{choose, echo, is_public, NatState};
use async_trait::async_trait;
use igd_next::{
    aio::{
        tokio::{search_gateway, Tokio},
        Gateway, Provider,
    },
    AddPortError, PortMappingProtocol, RemovePortError, RequestError, SearchOptions,
};
use serde::Deserialize;
use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket},
    time::Duration,
};
use tokio::{sync::Mutex, time::Instant};
use url::Url;

pub const LEASE_SECS: u32 = 3600;
const EXTERNAL_PORT: u16 = 443;
const DESCRIPTION: &str = "Tube2Pod";

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Mapping {
    #[default]
    Unknown,
    Mapped,
    Direct,
    NoGateway,
    PermanentOnly,
    Conflict,
    Failed(String),
    ListenerUnavailable,
    Existing,
    CleanupFailed,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Discovery {
    pub ip: Option<Ipv4Addr>,
    pub lan: Option<Ipv4Addr>,
    pub mapping: Mapping,
    pub nat: NatState,
    pub(crate) gateway: Option<Gateway<Tokio>>,
}

#[async_trait]
pub trait Network: Send + Sync {
    async fn discover(&self, check_echo: bool) -> Discovery;
    async fn maintain(&self, discovery: &Discovery, bound: Option<SocketAddr>) -> Mapping {
        if bound.is_some() {
            discovery.mapping.clone()
        } else {
            Mapping::ListenerUnavailable
        }
    }
    async fn release(&self) -> bool;
}

pub struct Igd {
    echo_url: Url,
    local_port: u16,
    client: reqwest::Client,
    attempts: Mutex<Vec<MappingAttempt>>,
}

impl Igd {
    pub fn new(echo_url: Url, local_port: u16) -> Self {
        Self {
            echo_url,
            local_port,
            client: reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .expect("HTTP client"),
            attempts: Mutex::default(),
        }
    }

    async fn select_ip(
        &self,
        check_echo: bool,
        wan: Option<Ipv4Addr>,
    ) -> (Option<Ipv4Addr>, NatState) {
        let seen = if check_echo || !wan.is_some_and(is_public) {
            echo(&self.client, &self.echo_url).await
        } else {
            None
        };
        choose(wan, seen)
    }

    async fn map_port(
        &self,
        attempts: &mut Vec<MappingAttempt>,
        gateway: Gateway<Tokio>,
        ip: Ipv4Addr,
    ) -> Mapping {
        let target = SocketAddr::new(ip.into(), self.local_port);
        let cleaned = cleanup_attempts(attempts, Some((&gateway, target))).await;
        if attempts.iter().any(|attempt| {
            attempt.gateway == gateway
                && (attempt.target != target || attempt.unexpected_lease.is_some())
        }) {
            return Mapping::CleanupFailed;
        }
        let mapping = self.write_lease(attempts, gateway, target).await;
        if cleaned {
            mapping
        } else {
            Mapping::CleanupFailed
        }
    }

    async fn write_lease(
        &self,
        attempts: &mut Vec<MappingAttempt>,
        gateway: Gateway<Tokio>,
        target: SocketAddr,
    ) -> Mapping {
        let lookup_at = Instant::now();
        let entry = match read_port(&gateway).await {
            Ok(entry) => entry,
            Err(error) => return error,
        };
        let previous = attempts
            .iter()
            .position(|attempt| attempt.gateway == gateway)
            .map(|index| attempts.swap_remove(index));
        let previous = match entry {
            Some(entry) => match previous {
                Some(mut attempt) if attempt.live() && owns_entry(&entry, target) => {
                    attempt.expires_at =
                        attempt.expires_at.min(lease_expiry(lookup_at, entry.lease));
                    if !attempt.live() {
                        return Mapping::Existing;
                    }
                    Some(attempt)
                }
                Some(attempt) if attempt.live() && entry.names_target(target) => {
                    attempts.push(attempt);
                    return Mapping::CleanupFailed;
                }
                _ if entry.enabled && entry.target() == target => return Mapping::Existing,
                _ => return Mapping::Conflict,
            },
            None => None,
        };
        // igd-next only serializes advertised arguments. Omitting the lease may default to permanent.
        if !gateway
            .control_schema
            .get("AddPortMapping")
            .is_some_and(|args| args.iter().any(|arg| arg == "NewLeaseDuration"))
        {
            attempts.extend(previous);
            return Mapping::PermanentOnly;
        }

        let expires_at = lease_expiry(Instant::now(), LEASE_SECS);
        // Record before sending: the router can apply the add even if the future is dropped.
        // An uncertain renewal is not proof that the previous lease's expiry moved.
        attempts.push(MappingAttempt {
            gateway: gateway.clone(),
            target,
            expires_at: previous.as_ref().map_or(expires_at, |old| old.expires_at),
            unexpected_lease: None,
        });
        match gateway_request(gateway.add_port(
            PortMappingProtocol::TCP,
            EXTERNAL_PORT,
            target,
            LEASE_SECS,
            DESCRIPTION,
        ))
        .await
        {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                let uncertain = matches!(error, AddPortError::RequestError(ref cause)
                    if !matches!(cause, RequestError::ErrorCode(..) | RequestError::UnsupportedAction(_)));
                if !uncertain && previous.is_none() {
                    attempts.pop();
                }
                return classify_add_error(&error);
            }
            Err(_) => return Mapping::Failed("UPnP request timed out".into()),
        }

        let lookup_at = Instant::now();
        let attempt = attempts
            .last_mut()
            .expect("the attempted write was recorded");
        attempt.expires_at = expires_at;
        match read_port(&gateway).await {
            Ok(Some(entry)) if entry.names_target(target) => {
                if (1..=LEASE_SECS).contains(&entry.lease) {
                    attempt.expires_at = expires_at.min(lease_expiry(lookup_at, entry.lease));
                    if entry.enabled && attempt.live() {
                        Mapping::Mapped
                    } else {
                        Mapping::Failed("UPnP mapping not active".into())
                    }
                } else {
                    // A successful Add immediately followed the lookup of an empty slot or owned lease.
                    attempt.unexpected_lease = Some(entry.lease);
                    if !remove_port(&gateway).await {
                        return Mapping::CleanupFailed;
                    }
                    attempts.pop();
                    if entry.lease == 0 {
                        Mapping::PermanentOnly
                    } else {
                        Mapping::Failed("UPnP granted an invalid lease duration".into())
                    }
                }
            }
            Ok(Some(_)) | Ok(None) => {
                attempts.pop();
                Mapping::Failed("UPnP lease could not be verified".into())
            }
            Err(_) => Mapping::CleanupFailed,
        }
    }
}

struct MappingAttempt {
    gateway: Gateway<Tokio>,
    target: SocketAddr,
    expires_at: Instant,
    unexpected_lease: Option<u32>,
}

impl MappingAttempt {
    fn live(&self) -> bool {
        self.expires_at > Instant::now()
    }

    // True when no known live lease remains, false when cleanup should be retried.
    async fn reconcile(&self) -> bool {
        if !self.live() {
            return true;
        }
        let entry = read_port(&self.gateway).await;
        if !self.live() {
            return true;
        }
        match entry {
            Ok(Some(entry)) if entry.names_target(self.target) => {
                if owns_entry(&entry, self.target) || self.unexpected_lease == Some(entry.lease) {
                    remove_port(&self.gateway).await
                } else {
                    // An unattributed permanent or unexpectedly long entry is not safe to delete.
                    false
                }
            }
            Ok(_) => true,
            Err(_) => false,
        }
    }
}

fn lease_expiry(since: Instant, seconds: u32) -> Instant {
    since + Duration::from_secs(u64::from(seconds))
}

async fn cleanup_attempts(
    attempts: &mut Vec<MappingAttempt>,
    keep: Option<(&Gateway<Tokio>, SocketAddr)>,
) -> bool {
    attempts.retain(MappingAttempt::live);
    let results = futures_util::future::join_all(attempts.iter().map(|attempt| async move {
        if keep == Some((&attempt.gateway, attempt.target)) && attempt.unexpected_lease.is_none() {
            None
        } else {
            Some(attempt.reconcile().await)
        }
    }))
    .await;
    let cleaned = results.iter().all(|result| *result != Some(false));
    let mut results = results.into_iter();
    attempts.retain(|attempt| results.next().unwrap() != Some(true) && attempt.live());
    cleaned
}

async fn remove_port(gateway: &Gateway<Tokio>) -> bool {
    // IGD deletes by key, not conditionally on the entry just read.
    matches!(
        gateway_request(gateway.remove_port(PortMappingProtocol::TCP, EXTERNAL_PORT)).await,
        Ok(Ok(())) | Ok(Err(RemovePortError::NoSuchPortMapping))
    )
}

#[derive(Deserialize)]
struct PortEntry {
    #[serde(rename = "NewInternalClient")]
    client: Ipv4Addr,
    #[serde(rename = "NewInternalPort")]
    port: u16,
    #[serde(rename = "NewPortMappingDescription")]
    description: String,
    #[serde(rename = "NewEnabled")]
    enabled: bool,
    #[serde(rename = "NewLeaseDuration")]
    lease: u32,
}

impl PortEntry {
    fn names_target(&self, target: SocketAddr) -> bool {
        self.description == DESCRIPTION && self.target() == target
    }

    fn target(&self) -> SocketAddr {
        SocketAddr::new(self.client.into(), self.port)
    }
}

fn owns_entry(entry: &PortEntry, target: SocketAddr) -> bool {
    entry.names_target(target) && (1..=LEASE_SECS).contains(&entry.lease)
}

#[derive(Deserialize)]
struct MappingEnvelope {
    #[serde(rename = "Body")]
    body: MappingBody,
}

#[derive(Deserialize)]
struct MappingBody {
    #[serde(rename = "$value")]
    reply: MappingReply,
}

#[derive(Deserialize)]
enum MappingReply {
    GetSpecificPortMappingEntryResponse(PortEntry),
    Fault { detail: MappingFault },
}

#[derive(Deserialize)]
struct MappingFault {
    #[serde(rename = "UPnPError")]
    error: MappingErrorCode,
}

#[derive(Deserialize)]
struct MappingErrorCode {
    #[serde(rename = "errorCode")]
    code: u16,
}

async fn read_port(gateway: &Gateway<Tokio>) -> Result<Option<PortEntry>, Mapping> {
    // igd-next 0.17 only exposes indexed enumeration, which can omit entries.
    const SERVICE: &str = "urn:schemas-upnp-org:service:WANIPConnection:1";
    let body = format!(
        r#"<s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/"><s:Body>
<u:GetSpecificPortMappingEntry xmlns:u="{SERVICE}">
<NewRemoteHost></NewRemoteHost><NewExternalPort>{EXTERNAL_PORT}</NewExternalPort><NewProtocol>TCP</NewProtocol>
</u:GetSpecificPortMappingEntry></s:Body></s:Envelope>"#,
    );
    let failed = || Mapping::Failed("UPnP mapping lookup failed".into());
    let response = gateway_request(Tokio::send_async(
        &gateway.to_string(),
        &format!(r#""{SERVICE}#GetSpecificPortMappingEntry""#),
        &body,
    ))
    .await
    .map_err(|_| failed())?
    .map_err(|_| failed())?;
    let envelope: MappingEnvelope = quick_xml::de::from_str(&response).map_err(|_| failed())?;
    match envelope.body.reply {
        MappingReply::GetSpecificPortMappingEntryResponse(entry) => Ok(Some(entry)),
        MappingReply::Fault { detail } if detail.error.code == 714 => Ok(None),
        _ => Err(failed()),
    }
}

async fn gateway_request<F: std::future::Future>(
    request: F,
) -> Result<F::Output, tokio::time::error::Elapsed> {
    tokio::time::timeout(Duration::from_secs(3), request).await
}

fn direct_ip(addrs: impl IntoIterator<Item = Ipv4Addr>) -> Option<Ipv4Addr> {
    addrs.into_iter().find(|ip| is_public(*ip))
}

fn classify_add_error(error: &AddPortError) -> Mapping {
    match error {
        AddPortError::PortInUse => Mapping::Conflict,
        AddPortError::OnlyPermanentLeasesSupported => Mapping::PermanentOnly,
        AddPortError::RequestError(_) => Mapping::Failed("UPnP request failed".into()),
        _ => Mapping::Failed(error.to_string()),
    }
}

#[async_trait]
impl Network for Igd {
    async fn discover(&self, check_echo: bool) -> Discovery {
        if (8400..=8403).contains(&self.local_port) {
            return Discovery {
                mapping: Mapping::Failed("Reserved sharing port".into()),
                ..Default::default()
            };
        }
        let direct = direct_ip(
            if_addrs::get_if_addrs()
                .unwrap_or_default()
                .into_iter()
                .filter_map(|interface| match interface.ip() {
                    IpAddr::V4(ip) => Some(ip),
                    _ => None,
                }),
        );
        let mut lan = crate::device::lan::address().ok().and_then(|ip| match ip {
            IpAddr::V4(ip) => Some(ip),
            _ => None,
        });
        let (wan, mapping, gateway) = if let Some(ip) = direct {
            lan = Some(ip);
            (Some(ip), Mapping::Direct, None)
        } else {
            let options = SearchOptions {
                timeout: Some(Duration::from_secs(3)),
                ..Default::default()
            };
            match search_gateway(options).await {
                Err(_) => (None, Mapping::NoGateway, None),
                Ok(gateway) => {
                    let wan = gateway_request(gateway.get_external_ip())
                        .await
                        .ok()
                        .and_then(Result::ok)
                        .and_then(|ip| match ip {
                            IpAddr::V4(ip) => Some(ip),
                            _ => None,
                        });
                    let route_lan = UdpSocket::bind("0.0.0.0:0")
                        .and_then(|socket| {
                            socket.connect(gateway.addr)?;
                            socket.local_addr()
                        })
                        .ok()
                        .and_then(|addr| match addr.ip() {
                            IpAddr::V4(ip) => Some(ip),
                            _ => None,
                        });
                    lan = route_lan.or(lan);
                    if route_lan.is_some() {
                        (wan, Mapping::Unknown, Some(gateway))
                    } else {
                        (wan, Mapping::ListenerUnavailable, None)
                    }
                }
            }
        };
        let (ip, nat) = self.select_ip(check_echo, wan).await;
        Discovery {
            ip,
            lan,
            mapping,
            nat,
            gateway,
        }
    }

    async fn maintain(&self, discovery: &Discovery, bound: Option<SocketAddr>) -> Mapping {
        let compatible = bound.is_some_and(|addr| {
            addr.is_ipv4()
                && addr.port() == self.local_port
                && !(8400..=8403).contains(&addr.port())
                && discovery
                    .lan
                    .is_none_or(|ip| addr.ip().is_unspecified() || addr.ip() == ip)
        });
        if compatible {
            if let (Some(gateway), Some(ip)) = (&discovery.gateway, discovery.lan) {
                return self
                    .map_port(&mut *self.attempts.lock().await, gateway.clone(), ip)
                    .await;
            }
        }
        let cleaned = self.release().await;
        if !cleaned {
            Mapping::CleanupFailed
        } else if compatible {
            discovery.mapping.clone()
        } else {
            Mapping::ListenerUnavailable
        }
    }

    async fn release(&self) -> bool {
        cleanup_attempts(&mut *self.attempts.lock().await, None).await
    }
}

#[cfg(test)]
pub(crate) struct FakeNetwork {
    state: std::sync::Mutex<FakeState>,
    gate: std::sync::Mutex<Option<std::sync::Arc<tokio::sync::Notify>>>,
}

#[cfg(test)]
struct FakeState {
    script: Vec<Discovery>,
    flags: Vec<bool>,
    releases: usize,
}

#[cfg(test)]
impl FakeNetwork {
    pub fn new(script: Vec<Discovery>) -> std::sync::Arc<Self> {
        assert!(!script.is_empty());
        std::sync::Arc::new(Self {
            state: std::sync::Mutex::new(FakeState {
                script,
                flags: vec![],
                releases: 0,
            }),
            gate: std::sync::Mutex::new(None),
        })
    }
    pub fn echo_flags(&self) -> Vec<bool> {
        self.state.lock().unwrap().flags.clone()
    }
    pub fn releases(&self) -> usize {
        self.state.lock().unwrap().releases
    }
    pub fn gate(&self) -> std::sync::Arc<tokio::sync::Notify> {
        let gate = std::sync::Arc::new(tokio::sync::Notify::new());
        *self.gate.lock().unwrap() = Some(gate.clone());
        gate
    }
}

#[cfg(test)]
#[async_trait]
impl Network for FakeNetwork {
    async fn discover(&self, check_echo: bool) -> Discovery {
        let gate = self.gate.lock().unwrap().clone();
        if let Some(gate) = gate {
            gate.notified().await;
        }
        let mut state = self.state.lock().unwrap();
        let index = state.flags.len().min(state.script.len() - 1);
        let result = state.script[index].clone();
        state.flags.push(check_echo);
        result
    }
    async fn release(&self) -> bool {
        self.state.lock().unwrap().releases += 1;
        true
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    const FIRST_LAN: Ipv4Addr = Ipv4Addr::new(192, 168, 1, 5);
    const SECOND_LAN: Ipv4Addr = Ipv4Addr::new(192, 168, 1, 6);

    #[test]
    fn ownership_requires_description_and_exact_finite_target() {
        let target = SocketAddr::new(FIRST_LAN.into(), 8443);
        for (client, port, description, lease, expected) in [
            (FIRST_LAN, 8443, "Tube2Pod", 3600, true),
            (SECOND_LAN, 8443, "Tube2Pod", 3600, false),
            (FIRST_LAN, 8444, "Tube2Pod", 3600, false),
            (FIRST_LAN, 8443, "Manual", 3600, false),
            (FIRST_LAN, 8443, "Tube2Pod", 0, false),
        ] {
            let entry = PortEntry {
                client,
                port,
                description: description.into(),
                enabled: true,
                lease,
            };
            assert_eq!(owns_entry(&entry, target), expected);
        }
    }

    pub(crate) type RouterRule = Option<(Ipv4Addr, &'static str)>;
    pub(crate) type RouterState = std::sync::Arc<std::sync::Mutex<RouterRule>>;

    async fn mock_gateway(
        initial: RouterRule,
        stall_add: bool,
    ) -> (Gateway<Tokio>, RouterState, tokio::task::JoinHandle<()>) {
        let (gateway, state, _, server) = mock_gateway_at(initial, stall_add, 8443).await;
        (gateway, state, server)
    }

    pub(crate) async fn mock_gateway_at(
        initial: RouterRule,
        stall_add: bool,
        port: u16,
    ) -> (
        Gateway<Tokio>,
        RouterState,
        std::sync::Arc<std::sync::atomic::AtomicUsize>,
        tokio::task::JoinHandle<()>,
    ) {
        let (gateway, rule, adds, _, server) =
            mock_gateway_with_lease(initial, stall_add, port, LEASE_SECS).await;
        (gateway, rule, adds, server)
    }

    async fn mock_gateway_with_lease(
        initial: RouterRule,
        stall_add: bool,
        port: u16,
        granted_lease: u32,
    ) -> (
        Gateway<Tokio>,
        RouterState,
        std::sync::Arc<std::sync::atomic::AtomicUsize>,
        std::sync::Arc<std::sync::atomic::AtomicBool>,
        tokio::task::JoinHandle<()>,
    ) {
        use axum::{
            http::{HeaderMap, StatusCode},
            routing::post,
            Router,
        };

        let state: RouterState = Default::default();
        *state.lock().unwrap() = initial;
        let rule = state.clone();
        let online = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let connected = online.clone();
        let adds = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = adds.clone();
        let app = Router::new().route("/", post(move |headers: HeaderMap, body: String| {
            let rule = rule.clone();
            let count = count.clone();
            let connected = connected.clone();
            async move {
                if !connected.load(std::sync::atomic::Ordering::SeqCst) {
                    return (StatusCode::SERVICE_UNAVAILABLE, String::new());
                }
                assert!(body.contains("<NewExternalPort>443</NewExternalPort>"));
                assert!(body.contains("<NewProtocol>TCP</NewProtocol>"));
                let action = headers["soapaction"].to_str().unwrap().trim_matches('"');
                let (status, response) = match action.split_once('#').unwrap().1 {
                    "GetSpecificPortMappingEntry" => match *rule.lock().unwrap() {
                        Some((ip, description)) => (StatusCode::OK, format!(
                            "<u:GetSpecificPortMappingEntryResponse xmlns:u=\"urn:schemas-upnp-org:service:WANIPConnection:1\">\
                             <NewInternalPort>{port}</NewInternalPort><NewInternalClient>{ip}</NewInternalClient>\
                             <NewEnabled>1</NewEnabled><NewPortMappingDescription>{description}</NewPortMappingDescription>\
                             <NewLeaseDuration>{granted_lease}</NewLeaseDuration></u:GetSpecificPortMappingEntryResponse>"
                        )),
                        None => (StatusCode::INTERNAL_SERVER_ERROR, "<s:Fault><detail><UPnPError>\
                            <errorCode>714</errorCode><errorDescription>NoSuchEntryInArray</errorDescription>\
                            </UPnPError></detail></s:Fault>".into()),
                    },
                    "AddPortMapping" => {
                        count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        assert!(body.contains(&format!("<NewInternalPort>{port}</NewInternalPort>")));
                        assert!(body.contains("<NewLeaseDuration>3600</NewLeaseDuration>"));
                        assert!(body.contains("<NewPortMappingDescription>Tube2Pod</NewPortMappingDescription>"));
                        let ip = body.split_once("<NewInternalClient>").unwrap().1
                            .split_once('<').unwrap().0.parse::<Ipv4Addr>().unwrap();
                        let conflict = {
                            let mut entry = rule.lock().unwrap();
                            // Same-target adds can overwrite a manual rule; target changes cannot.
                            if entry.is_some_and(|(previous, _)| previous != ip) {
                                true
                            } else {
                                *entry = Some((ip, "Tube2Pod"));
                                false
                            }
                        };
                        if conflict {
                            (StatusCode::INTERNAL_SERVER_ERROR, "<s:Fault><detail><UPnPError>\
                                <errorCode>718</errorCode><errorDescription>ConflictInMappingEntry</errorDescription>\
                                </UPnPError></detail></s:Fault>".into())
                        } else {
                            if stall_add {
                                std::future::pending::<()>().await;
                            }
                            (StatusCode::OK, "<AddPortMappingResponse/>".into())
                        }
                    }
                    "DeletePortMapping" => {
                        *rule.lock().unwrap() = None;
                        (StatusCode::OK, "<DeletePortMappingResponse/>".into())
                    }
                    _ => panic!("unexpected SOAP action: {action}"),
                };
                (status, format!("<s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\"><s:Body>{response}</s:Body></s:Envelope>"))
            }
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let gateway = Gateway {
            addr: listener.local_addr().unwrap(),
            root_url: String::new(),
            control_url: "/".into(),
            control_schema_url: String::new(),
            control_schema: [
                (
                    "AddPortMapping",
                    &[
                        "NewRemoteHost",
                        "NewExternalPort",
                        "NewProtocol",
                        "NewInternalPort",
                        "NewInternalClient",
                        "NewEnabled",
                        "NewPortMappingDescription",
                        "NewLeaseDuration",
                    ][..],
                ),
                (
                    "DeletePortMapping",
                    &["NewRemoteHost", "NewExternalPort", "NewProtocol"][..],
                ),
            ]
            .into_iter()
            .map(|(action, args)| {
                (
                    action.into(),
                    args.iter().map(|arg| (*arg).into()).collect(),
                )
            })
            .collect(),
            provider: Tokio,
        };
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (gateway, state, adds, online, server)
    }

    pub(crate) struct GatewayNetwork {
        pub gateway: Gateway<Tokio>,
        pub igd: Igd,
        pub lan: Ipv4Addr,
    }

    #[async_trait]
    impl Network for GatewayNetwork {
        async fn discover(&self, _: bool) -> Discovery {
            Discovery {
                ip: Some(Ipv4Addr::new(1, 1, 1, 1)),
                lan: Some(self.lan),
                gateway: Some(self.gateway.clone()),
                ..Default::default()
            }
        }
        async fn maintain(&self, discovery: &Discovery, bound: Option<SocketAddr>) -> Mapping {
            self.igd.maintain(discovery, bound).await
        }
        async fn release(&self) -> bool {
            self.igd.release().await
        }
    }

    #[tokio::test]
    async fn i2_scheduled_echo_recovers_and_tracks_ip_behind_private_wan() {
        use axum::{http::StatusCode, routing::get, Router};
        use std::sync::{
            atomic::{AtomicUsize, Ordering::SeqCst},
            Arc,
        };
        let reads = Arc::new(AtomicUsize::new(0));
        let requests = reads.clone();
        let app = Router::new().route(
            "/",
            get(move || async move {
                match requests.fetch_add(1, SeqCst) {
                    0 => (StatusCode::SERVICE_UNAVAILABLE, ""),
                    1 => (StatusCode::OK, "1.1.1.1"),
                    _ => (StatusCode::OK, "9.9.9.9"),
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let network = Igd::new(
            format!("http://{}", listener.local_addr().unwrap())
                .parse()
                .unwrap(),
            8443,
        );
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let wan = Some(FIRST_LAN);
        assert_eq!(
            network.select_ip(true, wan).await,
            (None, NatState::PrivateWan)
        );
        assert_eq!(
            network.select_ip(false, wan).await,
            (Some([1, 1, 1, 1].into()), NatState::PrivateWan)
        );
        assert_eq!(
            network.select_ip(false, wan).await,
            (Some([9, 9, 9, 9].into()), NatState::PrivateWan)
        );
        assert_eq!(
            network.select_ip(false, Some([1, 1, 1, 1].into())).await,
            (Some([1, 1, 1, 1].into()), NatState::Public)
        );
        assert_eq!(
            reads.load(SeqCst),
            3,
            "usable public WAN must suppress scheduled echo"
        );
        server.abort();
    }

    #[tokio::test]
    async fn i5_expired_attempt_never_reclaims_identical_replacement() {
        use std::sync::atomic::Ordering::SeqCst;
        let (gateway, rule, adds, server) = mock_gateway_at(None, false, 8443).await;
        let network = Igd::new("http://127.0.0.1:9".parse().unwrap(), 8443);
        let discovery = Discovery {
            lan: Some(FIRST_LAN),
            gateway: Some(gateway),
            ..Default::default()
        };
        let bound = Some("0.0.0.0:8443".parse().unwrap());
        assert_eq!(network.maintain(&discovery, bound).await, Mapping::Mapped);
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(3601)).await;
        tokio::time::resume();
        // The original expired. Put an indistinguishable, administrator-created rule in its place.
        *rule.lock().unwrap() = Some((FIRST_LAN, "Tube2Pod"));
        let mapping = network.maintain(&discovery, bound).await;
        assert_eq!(
            adds.load(SeqCst),
            1,
            "an expired attempt is not proof of ownership"
        );
        assert_ne!(
            mapping,
            Mapping::Mapped,
            "an existing rule is not automatically opened"
        );
        network.release().await;
        assert_eq!(*rule.lock().unwrap(), Some((FIRST_LAN, "Tube2Pod")));
        server.abort();
    }

    #[tokio::test]
    async fn i5_never_adds_when_gateway_does_not_advertise_lease_argument() {
        use std::sync::atomic::Ordering::SeqCst;
        let (mut gateway, _, adds, server) = mock_gateway_at(None, false, 8443).await;
        gateway
            .control_schema
            .get_mut("AddPortMapping")
            .unwrap()
            .retain(|arg| arg != "NewLeaseDuration");
        let network = Igd::new("http://127.0.0.1:9".parse().unwrap(), 8443);
        let discovery = Discovery {
            lan: Some(FIRST_LAN),
            gateway: Some(gateway),
            ..Default::default()
        };
        let _ = network
            .maintain(&discovery, Some("0.0.0.0:8443".parse().unwrap()))
            .await;
        assert_eq!(adds.load(SeqCst), 0);
        server.abort();
    }

    #[tokio::test]
    async fn i5_reconciles_permanent_result_of_just_completed_add() {
        let (gateway, rule, _, _, server) = mock_gateway_with_lease(None, false, 8443, 0).await;
        let network = Igd::new("http://127.0.0.1:9".parse().unwrap(), 8443);
        let discovery = Discovery {
            lan: Some(FIRST_LAN),
            gateway: Some(gateway),
            ..Default::default()
        };
        let mapping = network
            .maintain(&discovery, Some("0.0.0.0:8443".parse().unwrap()))
            .await;
        assert_ne!(
            mapping,
            Mapping::Mapped,
            "a permanent rule is not a finite lease"
        );
        assert_eq!(
            *rule.lock().unwrap(),
            None,
            "the unintended permanent rule must be reconciled"
        );
        server.abort();
    }

    #[tokio::test]
    async fn i5_release_retries_a_recovered_old_gateway() {
        use std::sync::atomic::Ordering::SeqCst;
        let (old, old_rule, _, online, old_server) =
            mock_gateway_with_lease(None, false, 8443, LEASE_SECS).await;
        let (new, new_rule, new_server) = mock_gateway(None, false).await;
        let network = Igd::new("http://127.0.0.1:9".parse().unwrap(), 8443);
        let discover = |gateway| Discovery {
            lan: Some(FIRST_LAN),
            gateway: Some(gateway),
            ..Default::default()
        };
        let bound = Some("0.0.0.0:8443".parse().unwrap());
        assert_eq!(
            network.maintain(&discover(old), bound).await,
            Mapping::Mapped
        );
        online.store(false, SeqCst);
        let second = network.maintain(&discover(new), bound).await;
        assert_eq!(*old_rule.lock().unwrap(), Some((FIRST_LAN, "Tube2Pod")));
        assert_eq!(*new_rule.lock().unwrap(), Some((FIRST_LAN, "Tube2Pod")));
        online.store(true, SeqCst);
        network.release().await;
        assert_eq!(
            *old_rule.lock().unwrap(),
            None,
            "unexpired failed cleanup must remain eligible"
        );
        assert_eq!(*new_rule.lock().unwrap(), None);
        assert_ne!(
            second,
            Mapping::Mapped,
            "report old cleanup failure, not just the new lease"
        );
        old_server.abort();
        new_server.abort();
    }

    #[tokio::test]
    async fn release_preserves_manual_and_replacement_rules() {
        let (gateway, rule, server) = mock_gateway(Some((FIRST_LAN, "Manual")), false).await;
        let network = Igd::new(Url::parse("http://127.0.0.1:9").unwrap(), 8443);
        assert_eq!(
            network
                .map_port(
                    &mut *network.attempts.lock().await,
                    gateway.clone(),
                    FIRST_LAN
                )
                .await,
            Mapping::Existing
        );
        network.release().await;
        assert_eq!(*rule.lock().unwrap(), Some((FIRST_LAN, "Manual")));

        *rule.lock().unwrap() = Some((FIRST_LAN, "Tube2Pod"));
        assert_eq!(
            network
                .map_port(
                    &mut *network.attempts.lock().await,
                    gateway.clone(),
                    FIRST_LAN
                )
                .await,
            Mapping::Existing
        );
        network.release().await;
        assert_eq!(*rule.lock().unwrap(), Some((FIRST_LAN, "Tube2Pod")));

        *rule.lock().unwrap() = None;
        assert_eq!(
            network
                .map_port(&mut *network.attempts.lock().await, gateway, FIRST_LAN)
                .await,
            Mapping::Mapped
        );
        *rule.lock().unwrap() = Some((SECOND_LAN, "Tube2Pod"));
        network.release().await;
        assert_eq!(*rule.lock().unwrap(), Some((SECOND_LAN, "Tube2Pod")));
        server.abort();
    }

    #[tokio::test]
    async fn dhcp_change_replaces_only_the_previous_owned_target() {
        let (gateway, rule, server) = mock_gateway(None, false).await;
        let network = Igd::new(Url::parse("http://127.0.0.1:9").unwrap(), 8443);
        assert_eq!(
            network
                .map_port(
                    &mut *network.attempts.lock().await,
                    gateway.clone(),
                    FIRST_LAN
                )
                .await,
            Mapping::Mapped
        );
        assert_eq!(
            network
                .map_port(
                    &mut *network.attempts.lock().await,
                    gateway.clone(),
                    SECOND_LAN
                )
                .await,
            Mapping::Mapped
        );
        assert_eq!(*rule.lock().unwrap(), Some((SECOND_LAN, "Tube2Pod")));

        *rule.lock().unwrap() = Some((SECOND_LAN, "Manual"));
        assert_eq!(
            network
                .map_port(&mut *network.attempts.lock().await, gateway, FIRST_LAN)
                .await,
            Mapping::Conflict
        );
        assert_eq!(*rule.lock().unwrap(), Some((SECOND_LAN, "Manual")));
        server.abort();
    }

    #[tokio::test]
    async fn release_reconciles_an_applied_add_that_timed_out() {
        let (gateway, rule, server) = mock_gateway(None, true).await;
        let network = Igd::new(Url::parse("http://127.0.0.1:9").unwrap(), 8443);
        assert_eq!(
            network
                .map_port(&mut *network.attempts.lock().await, gateway, FIRST_LAN)
                .await,
            Mapping::Failed("UPnP request timed out".into())
        );
        assert_eq!(*rule.lock().unwrap(), Some((FIRST_LAN, "Tube2Pod")));
        network.release().await;
        assert_eq!(*rule.lock().unwrap(), None);
        server.abort();
    }

    #[tokio::test]
    async fn gateway_request_is_bounded_when_server_stalls() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let gateway = Gateway {
            addr: listener.local_addr().unwrap(),
            root_url: String::new(),
            control_url: "/".into(),
            control_schema_url: String::new(),
            control_schema: Default::default(),
            provider: Tokio,
        };
        let server = tokio::spawn(async move {
            let (_stream, _) = listener.accept().await.unwrap();
            std::future::pending::<()>().await;
        });
        assert!(gateway_request(gateway.get_external_ip()).await.is_err());
        server.abort();
    }

    #[tokio::test]
    async fn reserved_ports_never_contact_router() {
        for port in 8400..=8403 {
            let network = Igd::new(Url::parse("http://127.0.0.1:9").unwrap(), port);
            assert!(matches!(
                network.discover(false).await.mapping,
                Mapping::Failed(_)
            ));
        }
    }

    #[test]
    fn direct_ip_picks_first_public_interface_address() {
        let p = |s: &str| s.parse::<Ipv4Addr>().unwrap();
        assert_eq!(
            direct_ip([p("192.168.1.5"), p("1.1.1.1")]),
            Some(p("1.1.1.1"))
        );
        assert_eq!(direct_ip([p("10.0.0.2"), p("100.64.0.1")]), None);
    }

    #[test]
    fn add_errors_map_to_user_states() {
        use igd_next::AddPortError;
        assert_eq!(
            classify_add_error(&AddPortError::PortInUse),
            Mapping::Conflict
        );
        assert_eq!(
            classify_add_error(&AddPortError::OnlyPermanentLeasesSupported),
            Mapping::PermanentOnly
        );
        let Mapping::Failed(message) = classify_add_error(&AddPortError::ActionNotAuthorized)
        else {
            panic!("expected failure")
        };
        assert!(!message.contains("http"));
        let Mapping::Failed(message) = classify_add_error(&AddPortError::RequestError(
            igd_next::RequestError::InvalidResponse("http://router.local/private".into()),
        )) else {
            panic!("expected failure")
        };
        assert_eq!(message, "UPnP request failed");
    }

    #[tokio::test]
    async fn fake_network_replays_script_and_counts() {
        let first = Discovery {
            mapping: Mapping::Direct,
            ..Default::default()
        };
        let second = Discovery {
            mapping: Mapping::Mapped,
            ..Default::default()
        };
        let network = FakeNetwork::new(vec![first.clone(), second.clone()]);
        assert_eq!(network.discover(true).await, first);
        assert_eq!(network.discover(false).await, second);
        assert_eq!(network.discover(false).await, second);
        assert_eq!(network.echo_flags(), vec![true, false, false]);
        network.release().await;
        assert_eq!(network.releases(), 1);
    }
}
