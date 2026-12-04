use super::public_ip::{choose, echo, is_public, NatState};
use async_trait::async_trait;
use igd_next::{
    aio::{
        tokio::{search_gateway, Tokio},
        Gateway,
    },
    AddPortError, PortMappingProtocol, SearchOptions,
};
use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket},
    time::Duration,
};
use tokio::sync::Mutex;
use url::Url;

pub const LEASE_SECS: u32 = 3600;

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
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Discovery {
    pub ip: Option<Ipv4Addr>,
    pub lan: Option<Ipv4Addr>,
    pub mapping: Mapping,
    pub nat: NatState,
}

#[async_trait]
pub trait Network: Send + Sync {
    async fn discover(&self, check_echo: bool) -> Discovery;
    async fn release(&self);
}

pub struct Igd {
    echo_url: Url,
    local_port: u16,
    client: reqwest::Client,
    gateway: Mutex<Option<Gateway<Tokio>>>,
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
            gateway: Mutex::new(None),
        }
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
        let mut owned = self.gateway.lock().await;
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
        let (wan, mapping) = if let Some(ip) = direct {
            (Some(ip), Mapping::Direct)
        } else {
            let options = SearchOptions {
                timeout: Some(Duration::from_secs(3)),
                ..Default::default()
            };
            match search_gateway(options).await {
                Err(_) => (None, Mapping::NoGateway),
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
                    let mapping = if let Some(ip) = route_lan {
                        match gateway_request(gateway.add_port(
                            PortMappingProtocol::TCP,
                            443,
                            SocketAddr::new(ip.into(), self.local_port),
                            LEASE_SECS,
                            "Tube2Pod",
                        ))
                        .await
                        {
                            Ok(Ok(())) => {
                                *owned = Some(gateway);
                                Mapping::Mapped
                            }
                            Ok(Err(error)) => classify_add_error(&error),
                            Err(_) => Mapping::Failed("UPnP request timed out".into()),
                        }
                    } else {
                        Mapping::Failed("Cannot determine gateway LAN address".into())
                    };
                    (wan, mapping)
                }
            }
        };
        let seen = if check_echo || wan.is_none() {
            echo(&self.client, &self.echo_url).await
        } else {
            None
        };
        let (ip, nat) = choose(wan, seen);
        Discovery {
            ip,
            lan,
            mapping,
            nat,
        }
    }

    async fn release(&self) {
        if let Some(gateway) = self.gateway.lock().await.take() {
            let _ = gateway_request(gateway.remove_port(PortMappingProtocol::TCP, 443)).await;
        }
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
    async fn release(&self) {
        self.state.lock().unwrap().releases += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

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
