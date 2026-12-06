//! The egress proxy: how sandbox containers with network reach the few hosts their jobs need,
//! and how the server reaches the hosts only it needs.
//!
//! It runs as `soropg-server --egress-proxy [address]` (default `0.0.0.0:8443`), in a pod of its
//! own. The gate starts a container that needs network with `--add-host <name>:<proxy>` for
//! exactly the names its job uses, so the container's TLS connection to `<name>:443` arrives
//! here. The proxy reads the TLS ClientHello and takes the server name (SNI) from it. It
//! forwards the connection only if:
//! - the name is on the allow-list (`EGRESS_ALLOW_HOSTS`), compared exactly after lowercasing
//!   and dropping one trailing dot; IP addresses are never names;
//! - the name resolves, and every address it resolves to is a public address that isn't in
//!   `EGRESS_DENY`.
//!
//! It then connects to one of the addresses it checked, on port 443, without resolving the
//! name again, sends the ClientHello on and copies bytes both ways without reading them. TLS
//! runs end to end between the container and the real host. Anything else is refused and
//! logged (client address, name, reason), without the client's data.
//!
//! The allow-list never takes the names in `REFUSED_SUFFIXES` (GitHub's, Docker's, Azure blob
//! storage): nothing a job does needs them.
//!
//! The server's own connections (sign-in, the AI provider) have an allow-list of their own,
//! `EGRESS_SERVER_ALLOW_HOSTS`, on a port of its own (`EGRESS_SERVER_LISTEN`, default
//! `0.0.0.0:9443`). Both come from the same pod address, so the proxy can't tell the server
//! from a sandbox container; the port does. What makes that hold is the deployment, which must
//! keep the containers off the server's port. Without `EGRESS_SERVER_ALLOW_HOSTS` the port
//! isn't opened. The two lists share no name and no connection limit.

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::BoxFuture;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;

pub const DEFAULT_LISTEN: &str = "0.0.0.0:8443";
const DEFAULT_SERVER_LISTEN: &str = "0.0.0.0:9443";
/// The port a proxy named without one is reached on (its Service's port for the containers).
const DEFAULT_PROXY_PORT: u16 = 443;
/// The largest TLS record (RFC 8446, 5.1). The ClientHello must fit in one.
const MAX_RECORD: usize = 16384;
const HELLO_TIMEOUT: Duration = Duration::from_secs(10);
const RESOLVE_TIMEOUT: Duration = Duration::from_secs(10);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// The longest a forwarded connection may stay open: longer than any job that has network.
const CONNECTION_LIFETIME: Duration = Duration::from_secs(600);
const UPSTREAM_PORT: u16 = 443;
const DEFAULT_MAX_CONNECTIONS: usize = 64;
const MAX_CONNECTIONS_CEILING: usize = 256;

/// Names (and their subdomains) that must not be reachable through this proxy; the allow-list
/// refuses them at startup. Keep in step with the deployment's routing notes.
pub const REFUSED_SUFFIXES: &[&str] = &[
    "github.com",
    "ghcr.io",
    "githubusercontent.com",
    "githubassets.com",
    "github.io",
    "githubapp.com",
    "blob.core.windows.net",
    "docker.io",
    "docker.com",
];

/// A host name as the proxy compares it: lowercase, without a trailing dot. Refuses IP
/// addresses and anything that isn't a plain DNS name.
pub fn normalize_host(raw: &str) -> Result<String, &'static str> {
    let lower = raw.to_ascii_lowercase();
    let name = lower.strip_suffix('.').unwrap_or(&lower);
    if name.parse::<IpAddr>().is_ok() {
        return Err("an IP address, not a name");
    }
    if name.is_empty() || name.len() > 253 || !name.contains('.') {
        return Err("not a host name");
    }
    for label in name.split('.') {
        let ok = !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
        if !ok {
            return Err("not a host name");
        }
    }
    // A last label of digits only is an address in some notation (e.g. "10.1"), not a name.
    if name.rsplit('.').next().is_some_and(|tld| tld.bytes().all(|b| b.is_ascii_digit())) {
        return Err("an IP address, not a name");
    }
    Ok(name.to_string())
}

/// The names connections may go to.
#[derive(Debug, Clone)]
pub struct AllowList(BTreeSet<String>);

impl AllowList {
    /// Names separated by commas or whitespace. `setting` is where they come from, for errors.
    pub fn parse(setting: &str, list: &str) -> Result<Self, String> {
        let mut names = BTreeSet::new();
        for entry in list.split(|c: char| c == ',' || c.is_whitespace()).filter(|e| !e.is_empty()) {
            let name = normalize_host(entry).map_err(|e| format!("{setting}: {entry:?} is {e}"))?;
            if REFUSED_SUFFIXES.iter().any(|s| name == *s || name.ends_with(&format!(".{s}"))) {
                return Err(format!("{setting}: {name} may not be on the allow-list"));
            }
            names.insert(name);
        }
        if names.is_empty() {
            return Err(format!("{setting} is empty"));
        }
        Ok(Self(names))
    }

    pub fn allows(&self, name: &str) -> bool {
        self.0.contains(name)
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.0.iter().map(String::as_str)
    }
}

/// An address range.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cidr {
    net: IpAddr,
    prefix: u8,
}

impl Cidr {
    const fn v4(a: u8, b: u8, c: u8, d: u8, prefix: u8) -> Self {
        Self { net: IpAddr::V4(Ipv4Addr::new(a, b, c, d)), prefix }
    }

    #[allow(clippy::too_many_arguments)]
    const fn v6(a: u16, b: u16, c: u16, d: u16, e: u16, f: u16, g: u16, h: u16, prefix: u8) -> Self {
        Self { net: IpAddr::V6(Ipv6Addr::new(a, b, c, d, e, f, g, h)), prefix }
    }

    /// `address/prefix`, or one address.
    pub fn parse(s: &str) -> Result<Self, String> {
        let (address, prefix) = match s.split_once('/') {
            Some((a, p)) => (a, Some(p)),
            None => (s, None),
        };
        let net: IpAddr = address.parse().map_err(|_| format!("{s:?} is not an address range"))?;
        let max = if net.is_ipv4() { 32 } else { 128 };
        let prefix = match prefix {
            Some(p) => p.parse::<u8>().ok().filter(|p| *p <= max).ok_or_else(|| format!("{s:?} has a bad prefix"))?,
            None => max,
        };
        Ok(Self { net, prefix })
    }

    pub fn contains(&self, ip: IpAddr) -> bool {
        match (self.net, ip) {
            (IpAddr::V4(net), IpAddr::V4(ip)) => {
                let mask = u32::MAX.checked_shl(32 - u32::from(self.prefix)).unwrap_or(0);
                u32::from(net) & mask == u32::from(ip) & mask
            }
            (IpAddr::V6(net), IpAddr::V6(ip)) => {
                let mask = u128::MAX.checked_shl(128 - u32::from(self.prefix)).unwrap_or(0);
                u128::from(net) & mask == u128::from(ip) & mask
            }
            _ => false,
        }
    }
}

/// IPv4 ranges that are never a public host (RFC 6890 and friends).
const REFUSED_V4: &[(Cidr, &str)] = &[
    (Cidr::v4(0, 0, 0, 0, 8), "this-network address"),
    (Cidr::v4(10, 0, 0, 0, 8), "private address"),
    (Cidr::v4(100, 64, 0, 0, 10), "shared (CGNAT) address"),
    (Cidr::v4(127, 0, 0, 0, 8), "loopback address"),
    (Cidr::v4(169, 254, 0, 0, 16), "link-local address"),
    (Cidr::v4(172, 16, 0, 0, 12), "private address"),
    (Cidr::v4(192, 0, 0, 0, 24), "protocol-assignment address"),
    (Cidr::v4(192, 0, 2, 0, 24), "documentation address"),
    (Cidr::v4(192, 88, 99, 0, 24), "relay address"),
    (Cidr::v4(192, 168, 0, 0, 16), "private address"),
    (Cidr::v4(198, 18, 0, 0, 15), "benchmarking address"),
    (Cidr::v4(198, 51, 100, 0, 24), "documentation address"),
    (Cidr::v4(203, 0, 113, 0, 24), "documentation address"),
    (Cidr::v4(224, 0, 0, 0, 4), "multicast address"),
    (Cidr::v4(240, 0, 0, 0, 4), "reserved address"),
];

/// Global unicast IPv6. Everything outside it is refused, which includes IPv4-mapped and
/// IPv4-compatible forms, loopback, link-local, unique-local and multicast.
const GLOBAL_V6: Cidr = Cidr::v6(0x2000, 0, 0, 0, 0, 0, 0, 0, 3);

/// Parts of global unicast IPv6 that are not a public host or that carry an IPv4 address.
const REFUSED_V6: &[(Cidr, &str)] = &[
    (Cidr::v6(0x2001, 0, 0, 0, 0, 0, 0, 0, 23), "protocol-assignment address"),
    (Cidr::v6(0x2001, 0x0db8, 0, 0, 0, 0, 0, 0, 32), "documentation address"),
    (Cidr::v6(0x2002, 0, 0, 0, 0, 0, 0, 0, 16), "6to4 address"),
    (Cidr::v6(0x3fff, 0, 0, 0, 0, 0, 0, 0, 20), "documentation address"),
];

/// Why `ip` may not be connected to, if it may not.
pub fn refused_address(ip: IpAddr, deny: &[Cidr]) -> Option<&'static str> {
    if deny.iter().any(|c| c.contains(ip)) {
        return Some("a denied address");
    }
    match ip {
        IpAddr::V4(_) => REFUSED_V4.iter().find(|(c, _)| c.contains(ip)).map(|(_, why)| *why),
        IpAddr::V6(_) => {
            if !GLOBAL_V6.contains(ip) {
                return Some("not a global IPv6 address");
            }
            REFUSED_V6.iter().find(|(c, _)| c.contains(ip)).map(|(_, why)| *why)
        }
    }
}

/// What the start of a connection holds so far.
#[derive(Debug, PartialEq, Eq)]
pub enum Hello {
    /// Not a whole TLS record yet.
    Incomplete,
    /// A ClientHello with this server name (as sent, not yet checked).
    ServerName(String),
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], &'static str> {
        if self.0.len() < n {
            return Err("malformed ClientHello");
        }
        let (head, rest) = self.0.split_at(n);
        self.0 = rest;
        Ok(head)
    }
    fn u8(&mut self) -> Result<usize, &'static str> {
        Ok(self.take(1)?[0] as usize)
    }
    fn u16(&mut self) -> Result<usize, &'static str> {
        let b = self.take(2)?;
        Ok(u16::from_be_bytes([b[0], b[1]]) as usize)
    }
    fn u24(&mut self) -> Result<usize, &'static str> {
        let b = self.take(3)?;
        Ok(((b[0] as usize) << 16) | ((b[1] as usize) << 8) | b[2] as usize)
    }
    fn remaining(&self) -> usize {
        self.0.len()
    }
}

/// Reads the server name from the first TLS record of a connection. The whole ClientHello
/// must be in that record, and it must carry exactly one host name.
pub fn server_name(buf: &[u8]) -> Result<Hello, &'static str> {
    if buf.len() < 5 {
        return Ok(Hello::Incomplete);
    }
    if buf[0] != 0x16 || buf[1] != 0x03 {
        return Err("not a TLS handshake");
    }
    let length = u16::from_be_bytes([buf[3], buf[4]]) as usize;
    if length == 0 || length > MAX_RECORD {
        return Err("bad TLS record length");
    }
    if buf.len() < 5 + length {
        return Ok(Hello::Incomplete);
    }
    let mut record = Reader(&buf[5..5 + length]);
    if record.u8()? != 1 {
        return Err("not a ClientHello");
    }
    if record.u24()? != record.remaining() {
        return Err("ClientHello not in exactly one TLS record");
    }
    record.take(2 + 32)?; // legacy version, random
    let n = record.u8()?;
    record.take(n)?; // session id
    let n = record.u16()?;
    record.take(n)?; // cipher suites
    let n = record.u8()?;
    record.take(n)?; // compression methods
    if record.remaining() == 0 {
        return Err("no server name");
    }
    let n = record.u16()?;
    let mut extensions = Reader(record.take(n)?);
    if record.remaining() != 0 {
        return Err("malformed ClientHello");
    }
    let mut found = None;
    while extensions.remaining() > 0 {
        let kind = extensions.u16()?;
        let n = extensions.u16()?;
        let body = extensions.take(n)?;
        if kind != 0 {
            continue;
        }
        if found.is_some() {
            return Err("more than one server name extension");
        }
        let mut body = Reader(body);
        let n = body.u16()?;
        let mut list = Reader(body.take(n)?);
        if body.remaining() != 0 {
            return Err("malformed ClientHello");
        }
        let mut host = None;
        while list.remaining() > 0 {
            let name_type = list.u8()?;
            let n = list.u16()?;
            let name = list.take(n)?;
            if name_type == 0 {
                if host.is_some() {
                    return Err("more than one server name");
                }
                host = Some(name);
            }
        }
        let host = host.ok_or("no host name in the server name extension")?;
        if !host.is_ascii() {
            return Err("server name is not ASCII");
        }
        found = Some(String::from_utf8_lossy(host).into_owned());
    }
    found.map(Hello::ServerName).ok_or("no server name")
}

/// Resolves a name (absolute, with its trailing dot) to its addresses.
pub type Resolver = Arc<dyn Fn(String) -> BoxFuture<'static, std::io::Result<Vec<IpAddr>>> + Send + Sync>;

fn system_resolver() -> Resolver {
    Arc::new(|name| {
        Box::pin(async move { Ok(tokio::net::lookup_host((name.as_str(), 0)).await?.map(|a| a.ip()).collect()) })
    })
}

/// A refused connection: the name the client asked for (if it got that far) and why.
#[derive(Debug)]
pub struct Refusal {
    pub host: Option<String>,
    pub reason: Cow<'static, str>,
}

impl Refusal {
    fn new(host: Option<&str>, reason: impl Into<Cow<'static, str>>) -> Self {
        Self { host: host.map(str::to_string), reason: reason.into() }
    }
}

/// A client-supplied name, made safe to log.
fn printable(s: &str) -> String {
    s.chars().take(255).flat_map(char::escape_default).collect()
}

pub struct EgressProxy {
    allow: AllowList,
    deny: Vec<Cidr>,
    resolve: Resolver,
    check: fn(IpAddr, &[Cidr]) -> Option<&'static str>,
    upstream_port: u16,
    connections: Arc<Semaphore>,
}

impl EgressProxy {
    pub fn new(allow: AllowList, deny: Vec<Cidr>, max_connections: usize) -> Self {
        Self {
            allow,
            deny,
            resolve: system_resolver(),
            check: refused_address,
            upstream_port: UPSTREAM_PORT,
            connections: Arc::new(Semaphore::new(max_connections)),
        }
    }

    /// Handles one connection: forwards it, or refuses and logs why.
    async fn handle(&self, list: &'static str, client: TcpStream, peer: SocketAddr) {
        if let Err(refusal) = self.forward(client).await {
            let host = refusal.host.as_deref().map(printable).unwrap_or_else(|| "-".into());
            tracing::warn!(list, peer = %peer.ip(), host = %host, reason = %refusal.reason, "egress refused");
        }
    }

    /// Checks the connection's ClientHello and, if it may go out, connects it to the checked
    /// address and copies bytes until either side closes or the lifetime runs out.
    pub async fn forward(&self, mut client: TcpStream) -> Result<(), Refusal> {
        let mut hello = Vec::with_capacity(2048);
        let name = tokio::time::timeout(HELLO_TIMEOUT, async {
            loop {
                if let Hello::ServerName(name) = server_name(&hello)? {
                    return Ok(name);
                }
                let mut chunk = [0u8; 4096];
                let n = client.read(&mut chunk).await.map_err(|_| "read failed")?;
                if n == 0 {
                    return Err("closed before a ClientHello");
                }
                hello.extend_from_slice(&chunk[..n]);
            }
        })
        .await
        .map_err(|_| Refusal::new(None, "no ClientHello in time"))?
        .map_err(|reason| Refusal::new(None, reason))?;

        let host = normalize_host(&name).map_err(|reason| Refusal::new(Some(&name), reason))?;
        if !self.allow.allows(&host) {
            return Err(Refusal::new(Some(&host), "not on the allow-list"));
        }
        let addresses = tokio::time::timeout(RESOLVE_TIMEOUT, (self.resolve)(format!("{host}.")))
            .await
            .map_err(|_| Refusal::new(Some(&host), "no DNS answer in time"))?
            .map_err(|e| Refusal::new(Some(&host), format!("DNS lookup failed: {e}")))?;
        if addresses.is_empty() {
            return Err(Refusal::new(Some(&host), "resolves to no address"));
        }
        // Every address must be allowed, not just the one used: the next lookup may pick another.
        for ip in &addresses {
            if let Some(why) = (self.check)(*ip, &self.deny) {
                return Err(Refusal::new(Some(&host), format!("resolves to {ip}, a {why}")));
            }
        }
        let target = addresses
            .iter()
            .find(|ip| ip.is_ipv4())
            .copied()
            .ok_or_else(|| Refusal::new(Some(&host), "resolves to no IPv4 address"))?;
        let mut upstream = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect((target, self.upstream_port)))
            .await
            .map_err(|_| Refusal::new(Some(&host), format!("no connection to {target} in time")))?
            .map_err(|e| Refusal::new(Some(&host), format!("connecting to {target} failed: {e}")))?;
        upstream
            .write_all(&hello)
            .await
            .map_err(|e| Refusal::new(Some(&host), format!("sending to {target} failed: {e}")))?;
        tracing::debug!(host = %host, %target, "egress forwarded");
        let _ = tokio::time::timeout(CONNECTION_LIFETIME, tokio::io::copy_bidirectional(&mut client, &mut upstream)).await;
        Ok(())
    }
}

/// The proxy's two allow-lists, each with its own connection limit: the sandbox containers',
/// and the server's with the address it listens on, if there is one.
struct Lists {
    sandbox: EgressProxy,
    server: Option<(String, EgressProxy)>,
}

impl Lists {
    /// `EGRESS_ALLOW_HOSTS` (required), `EGRESS_SERVER_ALLOW_HOSTS` and `EGRESS_SERVER_LISTEN`
    /// (the server's list, optional), `EGRESS_DENY` (address ranges, optional) and
    /// `EGRESS_MAX_CONNECTIONS` (for each list; default 64, at most 256).
    fn from_settings(get: impl Fn(&str) -> Option<String>) -> Result<Self, String> {
        let allow = AllowList::parse("EGRESS_ALLOW_HOSTS", &get("EGRESS_ALLOW_HOSTS").unwrap_or_default())?;
        // Set but empty is an error, like the other list: it's a mistake, not "no list".
        let server_allow = get("EGRESS_SERVER_ALLOW_HOSTS")
            .map(|list| AllowList::parse("EGRESS_SERVER_ALLOW_HOSTS", &list))
            .transpose()?;
        if let Some(name) = server_allow.iter().flat_map(AllowList::names).find(|name| allow.allows(name)) {
            return Err(format!(
                "{name} is on EGRESS_ALLOW_HOSTS and on EGRESS_SERVER_ALLOW_HOSTS; a host only the server needs \
                 must not be on EGRESS_ALLOW_HOSTS"
            ));
        }
        let deny = get("EGRESS_DENY")
            .unwrap_or_default()
            .split(|c: char| c == ',' || c.is_whitespace())
            .filter(|e| !e.is_empty())
            .map(|e| Cidr::parse(e).map_err(|err| format!("EGRESS_DENY: {err}")))
            .collect::<Result<Vec<_>, _>>()?;
        let setting = |name: &str| get(name).map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        let max_connections = match setting("EGRESS_MAX_CONNECTIONS") {
            None => DEFAULT_MAX_CONNECTIONS,
            Some(v) => v
                .parse::<usize>()
                .ok()
                .filter(|n| (1..=MAX_CONNECTIONS_CEILING).contains(n))
                .ok_or_else(|| format!("EGRESS_MAX_CONNECTIONS must be 1 to {MAX_CONNECTIONS_CEILING}"))?,
        };
        let server_listen = setting("EGRESS_SERVER_LISTEN").unwrap_or_else(|| DEFAULT_SERVER_LISTEN.to_string());
        Ok(Self {
            server: server_allow.map(|allow| (server_listen, EgressProxy::new(allow, deny.clone(), max_connections))),
            sandbox: EgressProxy::new(allow, deny, max_connections),
        })
    }
}

/// Runs the proxy on `listen` (and the server's list on its own address) until the process
/// ends. Refuses to start with a bad configuration.
pub async fn run(listen: &str) -> std::io::Result<()> {
    let lists = match Lists::from_settings(|name| std::env::var(name).ok()) {
        Ok(lists) => lists,
        Err(e) => {
            eprintln!("egress proxy: {e}");
            std::process::exit(2);
        }
    };
    serve(lists, listen).await
}

async fn serve(lists: Lists, listen: &str) -> std::io::Result<()> {
    // Both ports open before either takes a connection.
    let sandbox = TcpListener::bind(listen).await?;
    let server = match lists.server {
        Some((address, proxy)) => Some((TcpListener::bind(&address).await?, proxy)),
        None => None,
    };
    let sandbox = accept("sandbox", sandbox, lists.sandbox);
    match server {
        Some((listener, proxy)) => tokio::try_join!(sandbox, accept("server", listener, proxy)).map(|_| ()),
        None => sandbox.await,
    }
}

/// Takes connections for one list, for as long as the process runs.
async fn accept(list: &'static str, listener: TcpListener, proxy: EgressProxy) -> std::io::Result<()> {
    let proxy = Arc::new(proxy);
    tracing::info!(
        list,
        listen = %listener.local_addr()?,
        hosts = %proxy.allow.names().collect::<Vec<_>>().join(","),
        denied_ranges = proxy.deny.len(),
        "egress proxy listening"
    );
    loop {
        let (conn, peer) = match listener.accept().await {
            Ok(accepted) => accepted,
            Err(e) => {
                tracing::warn!(list, error = %e, "egress proxy accept failed");
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        let Ok(permit) = proxy.connections.clone().try_acquire_owned() else {
            tracing::warn!(list, peer = %peer.ip(), host = "-", reason = "too many connections", "egress refused");
            continue;
        };
        let proxy = proxy.clone();
        tokio::spawn(async move {
            let _permit = permit;
            proxy.handle(list, conn, peer).await;
        });
    }
}

/// Splits a proxy setting, `name` or `name:port` (port 443 without one).
fn proxy_name_and_port(proxy: &str) -> Result<(&str, u16), String> {
    let bad = || format!("the egress proxy {proxy:?} isn't a name or name:port");
    let (name, port) = match proxy.trim().split_once(':') {
        Some((name, port)) => (name, port.parse::<u16>().ok().filter(|p| *p != 0).ok_or_else(bad)?),
        None => (proxy.trim(), DEFAULT_PROXY_PORT),
    };
    if name.is_empty() {
        return Err(bad());
    }
    Ok((name, port))
}

/// An HTTP client builder whose connections to `url`'s host go to the egress proxy `proxy`
/// (`name` or `name:port`). The certificate is still checked against the host's own name.
pub async fn through(proxy: &str, url: &str, builder: reqwest::ClientBuilder) -> Result<reqwest::ClientBuilder, String> {
    let url = reqwest::Url::parse(url).map_err(|error| format!("{url:?} isn't an address: {error}"))?;
    let host = url.host_str().ok_or_else(|| format!("{url} has no host"))?;
    // A port in the address itself would win over the proxy's.
    if url.port().is_some() {
        return Err(format!("{url} has a port, so it can't go through the egress proxy"));
    }
    let (name, port) = proxy_name_and_port(proxy)?;
    let address = tokio::net::lookup_host((name, port))
        .await
        .map_err(|error| format!("can't resolve the egress proxy {name}: {error}"))?
        .next()
        .ok_or_else(|| format!("the egress proxy {name} has no address"))?;
    Ok(builder.resolve(host, address))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex_fixture(text: &str) -> Vec<u8> {
        hex::decode(text.trim()).unwrap()
    }

    /// A minimal ClientHello in one record. `names` go into one server name extension (as
    /// host names); `sni_extensions` repeats that extension.
    fn client_hello(names: &[&[u8]], sni_extensions: usize) -> Vec<u8> {
        let mut list = Vec::new();
        for name in names {
            list.push(0u8);
            list.extend_from_slice(&(name.len() as u16).to_be_bytes());
            list.extend_from_slice(name);
        }
        let mut sni = Vec::new();
        sni.extend_from_slice(&(list.len() as u16).to_be_bytes());
        sni.extend_from_slice(&list);
        let mut extensions = Vec::new();
        // An unrelated extension first (supported_versions).
        extensions.extend_from_slice(&[0x00, 0x2b, 0x00, 0x03, 0x02, 0x03, 0x04]);
        for _ in 0..sni_extensions {
            extensions.extend_from_slice(&[0x00, 0x00]);
            extensions.extend_from_slice(&(sni.len() as u16).to_be_bytes());
            extensions.extend_from_slice(&sni);
        }
        let mut body = vec![0x03, 0x03];
        body.extend_from_slice(&[7u8; 32]);
        body.push(0); // session id
        body.extend_from_slice(&[0x00, 0x02, 0x13, 0x01]); // one cipher suite
        body.extend_from_slice(&[0x01, 0x00]); // null compression
        body.extend_from_slice(&(extensions.len() as u16).to_be_bytes());
        body.extend_from_slice(&extensions);
        let mut handshake = vec![0x01];
        handshake.extend_from_slice(&(body.len() as u32).to_be_bytes()[1..]);
        handshake.extend_from_slice(&body);
        let mut record = vec![0x16, 0x03, 0x01];
        record.extend_from_slice(&(handshake.len() as u16).to_be_bytes());
        record.extend_from_slice(&handshake);
        record
    }

    #[test]
    fn host_names_are_compared_lowercase_without_the_trailing_dot() {
        assert_eq!(normalize_host("Index.Crates.IO.").unwrap(), "index.crates.io");
        assert_eq!(normalize_host("index.crates.io").unwrap(), "index.crates.io");
    }

    #[test]
    fn addresses_and_odd_names_are_not_host_names() {
        for bad in [
            "8.8.8.8", "10.0.0.1.", "::1", "[::1]", "2a04:4e42::137", "10.1", "0x7f.1", "localhost", "", ".",
            "a..b", "-a.com", "a-.com", "a_b.com", "index.crates.io..", "ex ample.com", "exämple.com",
        ] {
            assert!(normalize_host(bad).is_err(), "{bad:?} was accepted");
        }
    }

    #[test]
    fn the_allow_list_refuses_github_docker_and_blob_storage_names() {
        for bad in [
            "github.com", "api.github.com", "GHCR.IO.", "ghcr.io", "objects.githubusercontent.com",
            "pkg-containers.githubusercontent.com", "actions.githubusercontent.com", "github.githubassets.com",
            "x.github.io", "githubapp.com", "blob.core.windows.net", "someaccount.blob.core.windows.net",
            "docker.io", "registry-1.docker.io", "docker.com", "download.docker.com",
        ] {
            let list = format!("index.crates.io,{bad}");
            assert!(AllowList::parse("LIST", &list).is_err(), "{bad} was allowed");
        }
        // Only the names and their subdomains, not lookalikes.
        assert!(AllowList::parse("LIST", "notgithub.com, mydocker.io, core.windows.net").is_ok());
    }

    #[test]
    fn the_allow_list_matches_exact_names_only() {
        let allow = AllowList::parse("LIST", "index.crates.io, static.crates.io\nsoroban-testnet.stellar.org").unwrap();
        assert!(allow.allows("index.crates.io"));
        assert!(allow.allows("soroban-testnet.stellar.org"));
        for other in ["crates.io", "xindex.crates.io", "a.index.crates.io", "index.crates.io.evil.com", "stellar.org"] {
            assert!(!allow.allows(other), "{other} was allowed");
        }
        assert!(AllowList::parse("LIST", "").is_err());
        assert!(AllowList::parse("LIST", "8.8.8.8").is_err());
    }

    #[test]
    fn private_and_special_addresses_are_refused() {
        for bad in [
            "0.0.0.0", "10.43.0.1", "10.42.0.1", "100.64.0.1", "127.0.0.1", "169.254.169.254", "172.16.0.1",
            "172.31.255.255", "192.0.0.8", "192.0.2.1", "192.168.0.55", "198.18.0.1", "224.0.0.1", "240.0.0.1",
            "255.255.255.255", "::", "::1", "::ffff:8.8.8.8", "::ffff:10.0.0.1", "::10.0.0.1", "64:ff9b::a00:1",
            "fe80::1", "fc00::1", "fd12::1", "ff02::1", "2001::1", "2001:db8::1", "2002:a00:1::1",
        ] {
            let ip: IpAddr = bad.parse().unwrap();
            assert!(refused_address(ip, &[]).is_some(), "{bad} was allowed");
        }
        for good in ["151.101.194.137", "199.232.174.137", "104.18.7.25", "8.6.112.0", "2a04:4e42::137"] {
            let ip: IpAddr = good.parse().unwrap();
            assert_eq!(refused_address(ip, &[]), None, "{good} was refused");
        }
    }

    #[test]
    fn the_deny_list_adds_to_the_refused_ranges() {
        let deny = vec![Cidr::parse("88.201.225.137/32").unwrap(), Cidr::parse("95.182.119.0/24").unwrap()];
        assert!(refused_address("88.201.225.137".parse().unwrap(), &deny).is_some());
        assert!(refused_address("95.182.119.3".parse().unwrap(), &deny).is_some());
        assert_eq!(refused_address("88.201.225.138".parse().unwrap(), &deny), None);
        assert!(Cidr::parse("1.2.3.4/33").is_err());
        assert!(Cidr::parse("example.com").is_err());
        assert!(Cidr::parse("0.0.0.0/0").unwrap().contains("8.8.8.8".parse().unwrap()));
    }

    #[test]
    fn reads_the_server_name_from_real_client_hellos() {
        for (fixture, name) in [
            (include_str!("egress_proxy_hellos/stellar-testnet.hex"), "soroban-testnet.stellar.org"),
            (include_str!("egress_proxy_hellos/stellar-mainnet.hex"), "mainnet.sorobanrpc.com"),
            (include_str!("egress_proxy_hellos/cargo.hex"), "index.crates.io"),
        ] {
            let hello = hex_fixture(fixture);
            assert_eq!(server_name(&hello), Ok(Hello::ServerName(name.into())));
            // Any shorter prefix is still incomplete.
            for cut in [0, 4, 5, 100, hello.len() - 1] {
                assert_eq!(server_name(&hello[..cut]), Ok(Hello::Incomplete), "{name} cut at {cut}");
            }
        }
    }

    #[test]
    fn refuses_client_hellos_without_exactly_one_host_name() {
        assert_eq!(server_name(&client_hello(&[b"index.crates.io"], 1)), Ok(Hello::ServerName("index.crates.io".into())));
        assert_eq!(server_name(&client_hello(&[], 0)), Err("no server name"));
        assert!(server_name(&client_hello(&[], 1)).is_err());
        assert!(server_name(&client_hello(&[b"index.crates.io", b"evil.com"], 1)).is_err());
        assert!(server_name(&client_hello(&[b"index.crates.io"], 2)).is_err());
        assert!(server_name(&client_hello(&["exämple.com".as_bytes()], 1)).is_err());
    }

    #[test]
    fn refuses_anything_but_one_whole_client_hello_record() {
        assert_eq!(server_name(b"GET / HTTP/1.1\r\n\r\n"), Err("not a TLS handshake"));
        assert_eq!(server_name(b"CONNECT index.crates.io:443 HTTP/1.1\r\n"), Err("not a TLS handshake"));
        let mut hello = client_hello(&[b"index.crates.io"], 1);
        // The handshake claims more than the record holds (a ClientHello split across records).
        hello[7] = hello[7].wrapping_add(1);
        assert!(server_name(&hello).is_err());
        let mut too_long = vec![0x16, 0x03, 0x01];
        too_long.extend_from_slice(&((MAX_RECORD + 1) as u16).to_be_bytes());
        assert_eq!(server_name(&too_long), Err("bad TLS record length"));
    }

    #[test]
    fn settings_refuse_a_bad_configuration() {
        let settings = |allow: &'static str, deny: &'static str, max: &'static str| {
            move |name: &str| match name {
                "EGRESS_ALLOW_HOSTS" => Some(allow.to_string()),
                "EGRESS_DENY" => Some(deny.to_string()),
                "EGRESS_MAX_CONNECTIONS" => Some(max.to_string()),
                _ => None,
            }
        };
        assert!(Lists::from_settings(settings("index.crates.io", "88.201.225.137/32", "")).is_ok());
        assert!(Lists::from_settings(settings("index.crates.io,ghcr.io", "", "")).is_err());
        assert!(Lists::from_settings(settings("", "", "")).is_err());
        assert!(Lists::from_settings(settings("index.crates.io", "not-a-range", "")).is_err());
        assert!(Lists::from_settings(settings("index.crates.io", "", "0")).is_err());
        assert!(Lists::from_settings(settings("index.crates.io", "", "257")).is_err());
    }

    fn server_settings(server: Option<&'static str>) -> impl Fn(&str) -> Option<String> {
        move |name| match name {
            "EGRESS_ALLOW_HOSTS" => Some("index.crates.io, static.crates.io".to_string()),
            "EGRESS_SERVER_ALLOW_HOSTS" => server.map(str::to_string),
            "EGRESS_DENY" => Some("88.201.225.137/32".to_string()),
            _ => None,
        }
    }

    #[test]
    fn the_server_has_a_list_of_its_own() {
        let lists = Lists::from_settings(server_settings(Some("api.kimi.com,portal.example"))).unwrap();
        let (listen, server) = lists.server.unwrap();
        assert_eq!(listen, DEFAULT_SERVER_LISTEN);
        assert_eq!(server.allow.names().collect::<Vec<_>>(), ["api.kimi.com", "portal.example"]);
        assert_eq!(lists.sandbox.allow.names().collect::<Vec<_>>(), ["index.crates.io", "static.crates.io"]);
        assert_eq!(server.deny, lists.sandbox.deny, "both refuse the same addresses");
        assert!(!Arc::ptr_eq(&server.connections, &lists.sandbox.connections), "each has its own connection limit");
        assert!(Lists::from_settings(server_settings(None)).unwrap().server.is_none(), "no list, no port");
    }

    #[test]
    fn a_bad_server_list_is_refused() {
        for bad in ["", " , ", "api.github.com", "api.kimi.com,8.8.8.8"] {
            let refused = Lists::from_settings(server_settings(Some(bad))).err();
            assert!(refused.is_some_and(|e| e.contains("EGRESS_SERVER_ALLOW_HOSTS")), "{bad:?} was accepted");
        }
        // However it is written, a name may be on only one of the lists.
        for both in ["index.crates.io", "api.kimi.com,Static.Crates.io."] {
            let refused = Lists::from_settings(server_settings(Some(both))).err();
            assert!(refused.is_some_and(|e| e.contains("only the server needs")), "{both:?} was accepted");
        }
    }

    /// Whether `name` gets through the proxy on `port` (its upstream answers with one byte).
    async fn gets_through(port: u16, name: &str) -> bool {
        let mut conn = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        conn.write_all(&client_hello(&[name.as_bytes()], 1)).await.unwrap();
        let mut byte = [0u8; 1];
        matches!(tokio::time::timeout(Duration::from_secs(5), conn.read(&mut byte)).await, Ok(Ok(1)))
    }

    #[tokio::test]
    async fn each_port_forwards_only_its_own_list() {
        let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let upstream_port = upstream.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut conn, _)) = upstream.accept().await {
                let _ = conn.read(&mut [0u8; 4096]).await;
                let _ = conn.write_all(b"u").await;
            }
        });
        let list = |names: &str| {
            let mut proxy = EgressProxy::new(AllowList::parse("LIST", names).unwrap(), Vec::new(), 4);
            proxy.resolve = Arc::new(|_| Box::pin(async { Ok(loopback()) }));
            proxy.check = |_, _| None;
            proxy.upstream_port = upstream_port;
            proxy
        };
        let free_port = || std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let (sandbox_port, server_port) = (free_port(), free_port());
        let lists = Lists {
            sandbox: list("crates.example"),
            server: Some((format!("127.0.0.1:{server_port}"), list("portal.example"))),
        };
        tokio::spawn(async move { serve(lists, &format!("127.0.0.1:{sandbox_port}")).await });
        for port in [sandbox_port, server_port] {
            while TcpStream::connect(("127.0.0.1", port)).await.is_err() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
        assert!(gets_through(sandbox_port, "crates.example").await);
        assert!(!gets_through(sandbox_port, "portal.example").await, "a container reached the server's host");
        assert!(gets_through(server_port, "portal.example").await);
        assert!(!gets_through(server_port, "crates.example").await);
    }

    #[test]
    fn a_proxy_setting_is_a_name_with_or_without_a_port() {
        assert_eq!(proxy_name_and_port("egress-proxy.ns.svc.cluster.local"), Ok(("egress-proxy.ns.svc.cluster.local", 443)));
        assert_eq!(proxy_name_and_port(" egress-proxy:9443 "), Ok(("egress-proxy", 9443)));
        for bad in ["", ":9443", "egress-proxy:", "egress-proxy:0", "egress-proxy:x", "egress-proxy:70000", "a:1:2"] {
            assert!(proxy_name_and_port(bad).is_err(), "{bad:?} was accepted");
        }
    }

    #[tokio::test]
    async fn a_client_goes_to_the_proxys_port_with_the_hosts_own_name() {
        let proxy = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let setting = format!("127.0.0.1:{}", proxy.local_addr().unwrap().port());
        let client = through(&setting, "https://portal.example", reqwest::Client::builder()).await.unwrap().build().unwrap();
        tokio::spawn(async move { client.get("https://portal.example/api").send().await });
        let (mut conn, _) = tokio::time::timeout(Duration::from_secs(10), proxy.accept()).await.unwrap().unwrap();
        let mut hello = Vec::new();
        let name = loop {
            match server_name(&hello).unwrap() {
                Hello::ServerName(name) => break name,
                Hello::Incomplete => assert!(conn.read_buf(&mut hello).await.unwrap() > 0, "closed early"),
            }
        };
        assert_eq!(name, "portal.example");
        assert!(through(&setting, "https://portal.example:8443", reqwest::Client::builder()).await.is_err());
        assert!(through("proxy:0", "https://portal.example", reqwest::Client::builder()).await.is_err());
    }

    /// A proxy whose resolver answers from `answers` and that connects to `port`. With
    /// `allow_loopback`, loopback addresses pass the check (so the test's upstream is reachable);
    /// everything else is checked as in production.
    fn test_proxy(answers: Vec<(&'static str, Vec<IpAddr>)>, port: u16, allow_loopback: bool) -> EgressProxy {
        let answers = Arc::new(answers);
        let mut proxy = EgressProxy::new(
            AllowList::parse("LIST", "allowed.test.example, other.test.example").unwrap(),
            vec![Cidr::parse("203.0.114.9").unwrap()],
            4,
        );
        proxy.resolve = Arc::new(move |name| {
            let answers = answers.clone();
            Box::pin(async move {
                Ok(answers.iter().find(|(n, _)| *n == name).map(|(_, ips)| ips.clone()).unwrap_or_default())
            })
        });
        proxy.upstream_port = port;
        if allow_loopback {
            proxy.check = |ip, deny| if ip.is_loopback() { None } else { refused_address(ip, deny) };
        }
        proxy
    }

    /// Runs `hello` through the proxy; returns its verdict and what the upstream received.
    async fn through_proxy(proxy: EgressProxy, hello: Vec<u8>, upstream: TcpListener) -> (Result<(), Refusal>, Vec<u8>) {
        let front = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let front_addr = front.local_addr().unwrap();
        let client = tokio::spawn(async move {
            let mut conn = TcpStream::connect(front_addr).await.unwrap();
            conn.write_all(&hello).await.unwrap();
            conn.shutdown().await.ok();
            let mut answer = Vec::new();
            let _ = conn.read_to_end(&mut answer).await;
            answer
        });
        let received = tokio::spawn(async move {
            match tokio::time::timeout(Duration::from_secs(1), upstream.accept()).await {
                Ok(Ok((mut conn, _))) => {
                    let mut got = Vec::new();
                    conn.read_to_end(&mut got).await.unwrap();
                    conn.write_all(b"from upstream").await.unwrap();
                    got
                }
                _ => Vec::new(),
            }
        });
        let (conn, _) = front.accept().await.unwrap();
        let verdict = proxy.forward(conn).await;
        let got = received.await.unwrap();
        let answer = client.await.unwrap();
        if verdict.is_ok() {
            assert_eq!(answer, b"from upstream");
        }
        (verdict, got)
    }

    fn loopback() -> Vec<IpAddr> {
        vec!["127.0.0.1".parse().unwrap()]
    }

    #[tokio::test]
    async fn forwards_an_allowed_name_to_the_address_it_checked() {
        let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = upstream.local_addr().unwrap().port();
        let proxy = test_proxy(vec![("allowed.test.example.", loopback())], port, true);
        let hello = client_hello(&[b"Allowed.Test.Example."], 1);
        let (verdict, got) = through_proxy(proxy, hello.clone(), upstream).await;
        assert!(verdict.is_ok(), "{verdict:?}");
        assert_eq!(got, hello, "the upstream gets the ClientHello unchanged");
    }

    #[tokio::test]
    async fn refuses_a_name_that_is_not_on_the_list() {
        for name in [&b"evil.example"[..], b"allowed.test.example.evil.example", b"test.example", b"127.0.0.1"] {
            let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let proxy = test_proxy(vec![("evil.example.", loopback())], upstream.local_addr().unwrap().port(), true);
            let (verdict, got) = through_proxy(proxy, client_hello(&[name], 1), upstream).await;
            assert!(verdict.is_err(), "{} went through", String::from_utf8_lossy(name));
            assert!(got.is_empty());
        }
    }

    #[tokio::test]
    async fn refuses_a_name_if_any_of_its_addresses_is_refused() {
        for answer in [
            vec!["8.8.8.8".parse().unwrap(), "10.43.0.1".parse().unwrap()],
            vec!["192.168.0.55".parse().unwrap()],
            vec!["::ffff:8.8.8.8".parse().unwrap()],
            vec!["203.0.114.9".parse().unwrap()],
            vec![],
        ] {
            let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = upstream.local_addr().unwrap().port();
            let proxy = test_proxy(vec![("allowed.test.example.", answer.clone())], port, false);
            let (verdict, got) = through_proxy(proxy, client_hello(&[b"allowed.test.example"], 1), upstream).await;
            let refusal = verdict.expect_err("went through");
            assert_eq!(refusal.host.as_deref(), Some("allowed.test.example"), "{answer:?}");
            assert!(got.is_empty());
        }
    }

    #[tokio::test]
    async fn refuses_a_connection_that_is_not_tls() {
        let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = upstream.local_addr().unwrap().port();
        let proxy = test_proxy(vec![("allowed.test.example.", loopback())], port, true);
        let (verdict, got) =
            through_proxy(proxy, b"CONNECT allowed.test.example:443 HTTP/1.1\r\n\r\n".to_vec(), upstream).await;
        assert!(verdict.is_err());
        assert!(got.is_empty());
    }
}
