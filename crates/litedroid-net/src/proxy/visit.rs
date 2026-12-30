//! What a site sees when a phone comes through a proxy: from which address, and
//! where in the world that is.

use std::net::{IpAddr, Ipv4Addr};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::time::timeout;
use tokio_rustls::rustls::pki_types::ServerName;
use tokio_rustls::rustls::{ClientConfig, RootCertStore, crypto};

use super::names::{self, Names};
use super::tunnel::{self, Target, connect};
use super::{Proxy, ProxyError};

const PATIENCE: Duration = Duration::from_secs(20);
const LONGEST: usize = 64 * 1024;

/// The other end of a proxy.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Exit {
    pub ip: IpAddr,
    /// Another address was seen a moment later.
    #[serde(default)]
    pub changing: bool,
    /// Nobody could say where it is.
    pub place: Option<Site>,
    /// The server that is asked for names, through the proxy.
    pub dns: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Site {
    /// Two letters, such as `DE`.
    pub country: String,
    pub city: String,
    pub timezone: String,
    pub latitude: f64,
    pub longitude: f64,
}

/// Where a request goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Url {
    tls: bool,
    host: String,
    port: u16,
    path: String,
}

impl Url {
    pub fn parse(text: &str) -> Option<Self> {
        let (scheme, rest) = text.split_once("://")?;
        let tls = scheme == "https";
        let (place, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
        let (host, port) = match place.split_once(':') {
            Some((host, port)) => (host, port.parse().ok()?),
            None => (place, if tls { 443 } else { 80 }),
        };
        Some(Self { tls, host: host.to_string(), port, path: path.to_string() })
    }
}

/// Who is asked. The tests have servers of their own.
struct Services<'a> {
    address: &'a str,
    place: &'a str,
    dns: &'a [&'a str],
}

const SERVICES: Services = Services {
    address: "https://api.ipify.org/",
    place: "http://ip-api.com/json/?fields=status,countryCode,city,lat,lon,timezone,query",
    dns: &["https://dns.google/dns-query", "https://cloudflare-dns.com/dns-query"],
};

/// Go through the proxy as a phone would and look around. Blocks for some
/// seconds.
pub fn look(proxy: &Proxy) -> Result<Exit, ProxyError> {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build();
    let runtime = runtime.map_err(|error| ProxyError::Useless(error.to_string()))?;
    runtime.block_on(look_with(proxy, &SERVICES))
}

async fn look_with(proxy: &Proxy, services: &Services<'_>) -> Result<Exit, ProxyError> {
    let sight = async {
        let first = see(proxy, services).await?;
        // One that has changed just now is not one that always does.
        if first.1 { see(proxy, services).await } else { Ok(first) }
    };
    let (sight, dns) = tokio::join!(sight, find_names(proxy, services.dns));
    let (ip, changing, place) = sight?;
    Ok(Exit { ip, changing, place, dns: dns? })
}

/// The address, whether two servers saw different ones, and its place.
async fn see(
    proxy: &Proxy,
    services: &Services<'_>,
) -> Result<(IpAddr, bool, Option<Site>), ProxyError> {
    let (address, place) = tokio::join!(get(proxy, services.address), get(proxy, services.place));
    let place = place.ok().and_then(|body| serde_json::from_slice::<Value>(&body).ok());
    let told = |value: &Value| value["query"].as_str()?.parse::<IpAddr>().ok();
    let other = place.as_ref().and_then(told);
    let own = address.map(|body| String::from_utf8_lossy(&body).trim().parse::<IpAddr>().ok());
    let ip = match (own, other) {
        (Ok(Some(ip)), _) | (_, Some(ip)) => ip,
        (Err(error), None) => return Err(error),
        (Ok(None), None) => {
            return Err(ProxyError::Useless("nobody could tell its address".into()));
        }
    };
    Ok((ip, other.is_some_and(|other| other != ip), place.as_ref().and_then(site)))
}

fn site(answer: &Value) -> Option<Site> {
    let text = |name: &str| answer[name].as_str().map(str::to_string);
    let country = text("countryCode").filter(|code| code.len() == 2)?;
    Some(Site {
        country,
        city: text("city").unwrap_or_default(),
        timezone: text("timezone").filter(|zone| !zone.is_empty())?,
        latitude: answer["lat"].as_f64().filter(|value| value.abs() <= 90.0)?,
        longitude: answer["lon"].as_f64().filter(|value| value.abs() <= 180.0)?,
    })
}

/// The first server that knows names, if the proxy takes its answers: some only
/// let names through.
async fn find_names(proxy: &Proxy, servers: &[&str]) -> Result<String, ProxyError> {
    let mut why = ProxyError::Useless("no server for names is known".into());
    for server in servers {
        let Some(names) = Names::at(server) else { continue };
        let question = names::question("connectivitycheck.gstatic.com");
        let answer = match names.ask(proxy, &question).await {
            Ok(answer) => names::first_address(&answer),
            Err(error) => {
                why = ProxyError::Useless(format!("names cannot be asked through it: {error}"));
                continue;
            }
        };
        let Some(address) = answer else { continue };
        return match connect(proxy, &Target::Address(address), 80).await {
            Ok(_) => Ok((*server).to_string()),
            Err(error) => Err(ProxyError::Useless(format!("not for every address: {error}"))),
        };
    }
    Err(why)
}

async fn get(proxy: &Proxy, url: &str) -> Result<Vec<u8>, ProxyError> {
    let url = Url::parse(url).ok_or(ProxyError::Address("a service has a wrong address"))?;
    let work = async {
        let mut stream = open(proxy, &url).await?;
        let request = url.request("GET", "Connection: close\r\n", &[]);
        exchange(&mut stream, &request).await
    };
    timeout(PATIENCE, work).await.unwrap_or(Err(ProxyError::Silent))
}

pub(crate) trait Stream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Stream for T {}

#[allow(deprecated)] // `ring` has no post-quantum keys, which nobody needs here
static TLS: LazyLock<Arc<ClientConfig>> = LazyLock::new(|| {
    let roots = RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
    let config = ClientConfig::builder_with_provider(Arc::new(crypto::ring::default_provider()));
    let config = config.with_safe_default_protocol_versions().expect("ring knows them");
    Arc::new(config.with_root_certificates(roots).with_no_client_auth())
});

/// A connection with a server, through the proxy like any other.
pub(super) async fn open(proxy: &Proxy, url: &Url) -> Result<Box<dyn Stream>, ProxyError> {
    let target = match url.host.parse::<Ipv4Addr>() {
        Ok(address) => Target::Address(address),
        Err(_) => Target::Name(url.host.clone()),
    };
    let stream = connect(proxy, &target, url.port).await?;
    if !url.tls {
        return Ok(Box::new(stream));
    }
    let broken = |error: String| ProxyError::Useless(format!("no safe connection: {error}"));
    let name = ServerName::try_from(url.host.clone()).map_err(|error| broken(error.to_string()))?;
    let connector = tokio_rustls::TlsConnector::from(TLS.clone());
    let stream = connector.connect(name, stream).await;
    Ok(Box::new(stream.map_err(|error| broken(error.to_string()))?))
}

impl Url {
    pub fn request(&self, method: &str, more: &str, body: &[u8]) -> Vec<u8> {
        let Self { host, path, .. } = self;
        let head = format!("{method} {path} HTTP/1.1\r\nHost: {host}\r\nAccept: */*\r\n{more}\r\n");
        [head.as_bytes(), body].concat()
    }
}

/// Send a request and wait for the body of the answer.
pub(super) async fn exchange(
    stream: &mut (impl AsyncRead + AsyncWrite + Unpin),
    request: &[u8],
) -> Result<Vec<u8>, ProxyError> {
    let broken =
        |error: std::io::Error| ProxyError::Useless(format!("no answer: {}", error.kind()));
    stream.write_all(request).await.map_err(broken)?;
    stream.flush().await.map_err(broken)?;
    let (mut answer, mut piece) = (Vec::new(), [0; 4096]);
    loop {
        let read = stream.read(&mut piece).await;
        // Many servers close without saying so first.
        let length =
            read.or_else(|error| if answer.is_empty() { Err(broken(error)) } else { Ok(0) })?;
        answer.extend(&piece[..length]);
        if let Some(body) = body(&answer, length == 0) {
            let code = tunnel::status(&answer).unwrap_or(0);
            return if code == 200 {
                Ok(body)
            } else {
                Err(ProxyError::Useless(format!("a server answered with HTTP {code}")))
            };
        }
        if length == 0 || answer.len() > LONGEST {
            return Err(ProxyError::Useless("an answer has no end".into()));
        }
    }
}

/// The body, as soon as all of it is here.
fn body(answer: &[u8], over: bool) -> Option<Vec<u8>> {
    let end = answer.windows(4).position(|four| four == b"\r\n\r\n")? + 4;
    let head = String::from_utf8_lossy(&answer[..end]).to_ascii_lowercase();
    let field = |name: &str| head.lines().find_map(|line| line.strip_prefix(name)).map(str::trim);
    let mut rest = &answer[end..];
    if let Some(length) = field("content-length:") {
        return rest.get(..length.parse().ok()?).map(<[u8]>::to_vec);
    }
    if field("transfer-encoding:") != Some("chunked") {
        return over.then(|| rest.to_vec());
    }
    let mut whole = Vec::new();
    loop {
        let line = rest.windows(2).position(|two| two == b"\r\n")?;
        let size = std::str::from_utf8(&rest[..line]).ok()?.split(';').next()?.trim();
        let size = usize::from_str_radix(size, 16).ok()?;
        if size == 0 {
            return Some(whole);
        }
        whole.extend(rest.get(line + 2..line + 2 + size)?);
        rest = rest.get(line + 4 + size..)?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proxy::tests_of_proxies::{Site as Fake, proxy};

    #[test]
    fn finds_the_end_of_an_answer() {
        let whole = b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\nabc";
        assert_eq!(body(whole, false).unwrap(), b"abc");
        assert_eq!(body(&whole[..whole.len() - 1], false), None);
        let pieces = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n2;x\r\nde\r\n0\r\n\r\n";
        assert_eq!(body(pieces, false).unwrap(), b"abcde");
        assert_eq!(body(&pieces[..pieces.len() - 8], true), None);
        let open = b"HTTP/1.1 200 OK\r\n\r\nabc";
        assert_eq!((body(open, false), body(open, true)), (None, Some(b"abc".to_vec())));
    }

    const PLACE: &str = r#"{"status":"success","countryCode":"DE","city":"Berlin","lat":52.5,
        "lon":13.4,"timezone":"Europe/Berlin","query":"203.0.113.7"}"#;

    async fn visit(address: &str, place: &str) -> Result<Exit, ProxyError> {
        let address = Fake::answering(address).await;
        let place = Fake::answering(place).await;
        let dns = Fake::dns().await;
        let (proxy, _) = proxy("socks5", Some(("user", "secret"))).await;
        let services = Services { address: &address, place: &place, dns: &[&dns] };
        look_with(&proxy, &services).await
    }

    #[tokio::test]
    async fn knows_where_a_proxy_ends() {
        let exit = visit("203.0.113.7\n", PLACE).await.unwrap();
        assert_eq!((exit.ip.to_string().as_str(), exit.changing), ("203.0.113.7", false));
        let site = exit.place.unwrap();
        assert_eq!((site.country.as_str(), site.timezone.as_str()), ("DE", "Europe/Berlin"));
        assert_eq!((site.city.as_str(), site.latitude, site.longitude), ("Berlin", 52.5, 13.4));
    }

    #[tokio::test]
    async fn notices_an_address_that_changes_and_a_place_nobody_knows() {
        assert!(visit("203.0.113.8", PLACE).await.unwrap().changing);
        let exit = visit("203.0.113.8", r#"{"status":"fail"}"#).await.unwrap();
        assert_eq!((exit.changing, exit.place), (false, None));
        assert!(visit("<html>", "<html>").await.is_err());
    }
}
