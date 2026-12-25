// Modified by GrottoAI for baml-grotto (2026-12)
// Shared AWS SDK transport for Bedrock and playground credential discovery.
#[cfg(feature = "bedrock")]
pub mod aws;

use anyhow::{Context, Result};
use web_time::Duration;

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use std::{net::SocketAddr, sync::Arc, time::Duration};

    use dashmap::DashMap;
    use once_cell::sync::Lazy;
    use reqwest::dns::{Addrs, Name, Resolve, Resolving};

    const DEFAULT_MAX_DNS_ADDRS: usize = 2;
    const DEFAULT_POOL_IDLE_TIMEOUT_MS: u64 = 30_000;
    const DEFAULT_TCP_KEEPALIVE_MS: u64 = 15_000;
    const DEFAULT_H2_KEEPALIVE_INTERVAL_MS: u64 = 10_000;
    const DEFAULT_H2_KEEPALIVE_TIMEOUT_MS: u64 = 10_000;
    const MAX_CACHED_CLIENTS: usize = 128;

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    pub(super) struct ClientCacheKey {
        pub(super) pid: u32,
        pub(super) enable_connection_pooling: bool,
        pub(super) connect_timeout_ms: Option<u64>,
        pub(super) danger_accept_invalid_certs: bool,
        pub(super) pool_idle_timeout_ms: u64,
        pub(super) tcp_keepalive_ms: u64,
        pub(super) max_dns_addrs: usize,
    }

    static HTTP_CLIENT_CACHE: Lazy<DashMap<ClientCacheKey, reqwest::Client>> =
        Lazy::new(DashMap::new);

    fn env_u64(name: &str, default: u64) -> u64 {
        std::env::var(name)
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(default)
    }

    fn env_usize(name: &str, default: usize) -> usize {
        std::env::var(name)
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok())
            .unwrap_or(default)
    }

    pub(super) fn max_dns_addrs() -> usize {
        env_usize("BAML_HTTP_MAX_DNS_ADDRS", DEFAULT_MAX_DNS_ADDRS)
    }

    pub(super) fn tcp_keepalive_ms() -> u64 {
        env_u64("BAML_HTTP_TCP_KEEPALIVE_MS", DEFAULT_TCP_KEEPALIVE_MS)
    }

    pub(super) fn pool_idle_timeout_ms() -> u64 {
        env_u64(
            "BAML_HTTP_POOL_IDLE_TIMEOUT_MS",
            DEFAULT_POOL_IDLE_TIMEOUT_MS,
        )
    }

    /// Cap DNS results so `hyper-util`'s legacy `HttpConnector` does not split
    /// `connect_timeout` across 10+ A/AAAA records (e.g. `aiplatform.googleapis.com`).
    /// Preserves OS address-family preference while interleaving IPv4/IPv6 when both exist.
    pub(super) fn cap_addrs(addrs: Vec<SocketAddr>, max_addrs: usize) -> Vec<SocketAddr> {
        if max_addrs == 0 || addrs.len() <= max_addrs {
            return addrs;
        }
        let first_is_v4 = addrs[0].is_ipv4();
        let mut primary = Vec::new();
        let mut secondary = Vec::new();
        for addr in addrs {
            if addr.is_ipv4() == first_is_v4 {
                primary.push(addr);
            } else {
                secondary.push(addr);
            }
        }
        let mut primary = primary.into_iter();
        let mut secondary = secondary.into_iter();
        let mut out = Vec::with_capacity(max_addrs);
        while out.len() < max_addrs {
            let mut progressed = false;
            if let Some(addr) = primary.next() {
                out.push(addr);
                progressed = true;
                if out.len() == max_addrs {
                    break;
                }
            }
            if let Some(addr) = secondary.next() {
                out.push(addr);
                progressed = true;
            }
            if !progressed {
                break;
            }
        }
        out
    }

    #[derive(Debug, Clone, Copy)]
    pub(super) struct CappedDnsResolver {
        max_addrs: usize,
    }

    impl CappedDnsResolver {
        pub(super) fn new(max_addrs: usize) -> Self {
            Self { max_addrs }
        }
    }

    impl Resolve for CappedDnsResolver {
        fn resolve(&self, name: Name) -> Resolving {
            let max_addrs = self.max_addrs;
            Box::pin(async move {
                let addrs: Vec<SocketAddr> =
                    tokio::net::lookup_host((name.as_str(), 0)).await?.collect();
                let capped = cap_addrs(addrs, max_addrs);
                let iter: Addrs = Box::new(capped.into_iter());
                Ok(iter)
            })
        }
    }

    pub(super) fn build_client_with_key(
        key: ClientCacheKey,
    ) -> anyhow::Result<reqwest::Client> {
        let mut builder = reqwest::Client::builder()
            .danger_accept_invalid_certs(key.danger_accept_invalid_certs)
            .http2_keep_alive_interval(Some(Duration::from_millis(
                DEFAULT_H2_KEEPALIVE_INTERVAL_MS,
            )))
            .http2_keep_alive_timeout(Duration::from_millis(DEFAULT_H2_KEEPALIVE_TIMEOUT_MS));

        if key.max_dns_addrs > 0 {
            builder = builder.dns_resolver(Arc::new(CappedDnsResolver::new(key.max_dns_addrs)));
        }

        if key.tcp_keepalive_ms > 0 {
            builder = builder.tcp_keepalive(Some(Duration::from_millis(key.tcp_keepalive_ms)));
        }

        if key.enable_connection_pooling {
            builder = builder.http2_keep_alive_while_idle(true);
            if key.pool_idle_timeout_ms > 0 {
                builder = builder
                    .pool_idle_timeout(Some(Duration::from_millis(key.pool_idle_timeout_ms)));
            }
        } else {
            builder = builder
                // To prevent stalling in python, we set the pool to 0 and idle timeout to 0.
                // See:
                // https://github.com/seanmonstar/reqwest/issues/600
                // https://github.com/denoland/deno/issues/28853
                // https://github.com/hyperium/hyper/issues/2312
                // https://github.com/Azure/azure-sdk-for-rust/pull/1550
                .pool_max_idle_per_host(0)
                .pool_idle_timeout(Duration::from_nanos(1));
        }

        if let Some(ms) = key.connect_timeout_ms {
            builder = builder.connect_timeout(Duration::from_millis(ms));
        }

        builder
            .build()
            .map_err(anyhow::Error::from)
    }

    pub(super) fn get_or_create_http_client(
        http_config: &internal_llm_client::HttpConfig,
    ) -> anyhow::Result<reqwest::Client> {
        let danger_accept_invalid_certs = matches!(
            std::env::var("DANGER_ACCEPT_INVALID_CERTS").as_deref(),
            Ok("1")
        );
        let key = ClientCacheKey {
            pid: std::process::id(),
            enable_connection_pooling: http_config.enable_connection_pooling,
            connect_timeout_ms: http_config.connect_timeout_ms.filter(|&ms| ms > 0),
            danger_accept_invalid_certs,
            pool_idle_timeout_ms: if http_config.enable_connection_pooling {
                pool_idle_timeout_ms()
            } else {
                0
            },
            tcp_keepalive_ms: tcp_keepalive_ms(),
            max_dns_addrs: max_dns_addrs(),
        };

        // Pooled clients bind idle Hyper connection drivers to the Tokio runtime
        // that opens them. Only share the process-global cache for pooled clients
        // when confirmed to be executing on BamlRuntime's singleton Tokio runtime.
        // Callers on external Tokio runtimes or outside Tokio receive an uncached
        // pooled client so idle drivers are never shared across executors.
        // (Note: BamlRuntime.clients still caches resolved providers per runtime.)
        let use_global_cache =
            !key.enable_connection_pooling || crate::is_on_baml_tokio_singleton();

        if use_global_cache {
            if let Some(cached) = HTTP_CLIENT_CACHE.get(&key) {
                return Ok(cached.value().clone());
            }
        }

        let client = build_client_with_key(key)?;
        if use_global_cache && HTTP_CLIENT_CACHE.len() < MAX_CACHED_CLIENTS {
            return Ok(HTTP_CLIENT_CACHE
                .entry(key)
                .or_insert_with(|| client)
                .value()
                .clone());
        }
        Ok(client)
    }
}

fn builder() -> reqwest::ClientBuilder {
    cfg_if::cfg_if! {
        if #[cfg(target_arch = "wasm32")] {
            reqwest::Client::builder()
        } else {
            let danger_accept_invalid_certs = matches!(std::env::var("DANGER_ACCEPT_INVALID_CERTS").as_deref(), Ok("1"));
            let mut b = reqwest::Client::builder()
                // NB: we can NOT set a total request timeout here: our users
                // regularly have requests that take multiple minutes, due to how
                // long LLMs take
                .connect_timeout(Duration::from_secs(10))
                .danger_accept_invalid_certs(danger_accept_invalid_certs)
                .http2_keep_alive_interval(Some(Duration::from_secs(10)))
                .http2_keep_alive_timeout(Duration::from_secs(10))
                // To prevent stalling in python, we set the pool to 0 and idle timeout to 0.
                // See:
                // https://github.com/seanmonstar/reqwest/issues/600
                // https://github.com/denoland/deno/issues/28853
                // https://github.com/hyperium/hyper/issues/2312
                // https://github.com/Azure/azure-sdk-for-rust/pull/1550
                .pool_max_idle_per_host(0)
                .pool_idle_timeout(std::time::Duration::from_nanos(1));
            let max_dns = native::max_dns_addrs();
            if max_dns > 0 {
                b = b.dns_resolver(std::sync::Arc::new(native::CappedDnsResolver::new(max_dns)));
            }
            let keepalive_ms = native::tcp_keepalive_ms();
            if keepalive_ms > 0 {
                b = b.tcp_keepalive(Some(std::time::Duration::from_millis(keepalive_ms)));
            }
            b
        }
    }
}

pub fn create_client() -> Result<reqwest::Client> {
    builder().build().context("Failed to create reqwest client")
}

pub fn create_http_client(
    http_config: &internal_llm_client::HttpConfig,
) -> Result<reqwest::Client> {
    cfg_if::cfg_if! {
        if #[cfg(target_arch = "wasm32")] {
            // WASM doesn't support timeouts, use default builder
            reqwest::Client::builder()
                .build()
                .context("Failed to create reqwest client")
        } else {
            native::get_or_create_http_client(http_config)
                .context("Failed to create reqwest client")
        }
    }
}

pub(crate) fn create_tracing_client() -> Result<reqwest::Client> {
    cfg_if::cfg_if! {
        if #[cfg(target_arch = "wasm32")] {
            let cb = builder();
        } else {
            let cb = builder()
                // Wait up to 30s to send traces to the backend
                .read_timeout(Duration::from_secs(30));

        }
    }

    cb.build().context("Failed to create reqwest client")
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };

    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::{TcpListener, TcpStream},
    };

    use super::create_http_client;

    const RESPONSE: &[u8] =
        b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: keep-alive\r\n\r\nok";

    async fn serve_connection(mut socket: TcpStream) {
        let mut pending = Vec::new();
        let mut buffer = [0_u8; 4096];

        loop {
            let bytes_read = socket.read(&mut buffer).await.unwrap();
            if bytes_read == 0 {
                return;
            }
            pending.extend_from_slice(&buffer[..bytes_read]);

            while let Some(header_end) = pending.windows(4).position(|bytes| bytes == b"\r\n\r\n") {
                pending.drain(..header_end + 4);
                socket.write_all(RESPONSE).await.unwrap();
            }
        }
    }

    async fn accepted_connections(enable_connection_pooling: bool) -> usize {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let connection_count = Arc::new(AtomicUsize::new(0));
        let server_count = Arc::clone(&connection_count);
        let server = tokio::spawn(async move {
            loop {
                let (socket, _) = listener.accept().await.unwrap();
                server_count.fetch_add(1, Ordering::Relaxed);
                tokio::spawn(serve_connection(socket));
            }
        });

        let client = create_http_client(&internal_llm_client::HttpConfig {
            enable_connection_pooling,
            ..Default::default()
        })
        .unwrap();

        for _ in 0..3 {
            let response = client
                .get(format!("http://{address}"))
                .send()
                .await
                .unwrap();
            assert_eq!(response.text().await.unwrap(), "ok");
        }

        let accepted = connection_count.load(Ordering::Relaxed);
        server.abort();
        accepted
    }

    #[tokio::test]
    async fn connection_pooling_is_opt_in() {
        assert_eq!(accepted_connections(false).await, 3);
        assert_eq!(accepted_connections(true).await, 1);
    }

    #[test]
    fn cap_addrs_single_family_and_dual_stack() {
        use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

        let v4 = |last: u8| SocketAddr::new(IpAddr::V4(Ipv4Addr::new(10, 0, 0, last)), 0);
        let v6 = |last: u16| SocketAddr::new(IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, last)), 0);

        let ten_v4: Vec<SocketAddr> = (1..=10).map(v4).collect();
        assert_eq!(super::native::cap_addrs(ten_v4.clone(), 2), vec![v4(1), v4(2)]);
        assert_eq!(super::native::cap_addrs(ten_v4.clone(), 3), vec![v4(1), v4(2), v4(3)]);
        assert_eq!(super::native::cap_addrs(ten_v4.clone(), 0).len(), 10);

        // Dual-stack interleaving preserves preferred family first and includes the other family.
        let dual = vec![v6(1), v6(2), v6(3), v4(1), v4(2)];
        assert_eq!(super::native::cap_addrs(dual.clone(), 2), vec![v6(1), v4(1)]);
        assert_eq!(super::native::cap_addrs(dual, 3), vec![v6(1), v4(1), v6(2)]);
    }

    #[test]
    fn create_http_client_reuses_pool_on_baml_singleton_and_isolates_external_runtimes() {
        let singleton = crate::BamlRuntime::get_tokio_singleton().unwrap();
        let (address, connection_count, server) = crate::block_on_baml_tokio(&singleton, async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let connection_count = Arc::new(AtomicUsize::new(0));
            let server_count = Arc::clone(&connection_count);
            let server = tokio::spawn(async move {
                loop {
                    let (socket, _) = listener.accept().await.unwrap();
                    server_count.fetch_add(1, Ordering::SeqCst);
                    tokio::spawn(serve_connection(socket));
                }
            });
            (address, connection_count, server)
        });

        let cfg = internal_llm_client::HttpConfig {
            enable_connection_pooling: true,
            connect_timeout_ms: Some(1500),
            ..Default::default()
        };

        // Repeated calls on BamlRuntime's Tokio singleton hit the cache and reuse pooled
        // connections across separate `create_http_client` calls. Hyper returns idle HTTP/1
        // sockets on a background task, so an individual request can race pool reinsertion
        // on a busy multi-threaded runtime; verify observable reuse within a bounded loop
        // instead of requiring every request to hit the first socket.
        let mut singleton_reused = false;
        crate::block_on_baml_tokio(&singleton, async {
            for attempt in 0..32 {
                let before = connection_count.load(Ordering::SeqCst);
                let client = create_http_client(&cfg).unwrap();
                let response = client
                    .get(format!("http://{address}"))
                    .send()
                    .await
                    .unwrap();
                assert_eq!(response.text().await.unwrap(), "ok");
                let after = connection_count.load(Ordering::SeqCst);
                if before > 0 && after == before {
                    singleton_reused = true;
                    break;
                }
                if attempt < 16 {
                    tokio::task::yield_now().await;
                } else {
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                }
            }
        });
        assert!(
            singleton_reused,
            "repeated create_http_client() calls on BamlRuntime's singleton must reuse a pooled connection"
        );

        // Two separate current-thread runtimes must NOT share a pooled client (which would
        // stall runtime B on a Hyper driver parked on runtime A).
        let rt_a = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let rt_b = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();

        let before_rt_a = connection_count.load(Ordering::SeqCst);
        rt_a.block_on(async {
            let client = create_http_client(&cfg).unwrap();
            let response = client
                .get(format!("http://{address}"))
                .send()
                .await
                .unwrap();
            assert_eq!(response.text().await.unwrap(), "ok");
        });
        assert!(connection_count.load(Ordering::SeqCst) > before_rt_a);

        // Keep rt_a alive (not dropped) while rt_b sends a request with the same HttpConfig.
        let before_rt_b = connection_count.load(Ordering::SeqCst);
        rt_b.block_on(async {
            let client = create_http_client(&cfg).unwrap();
            let response = tokio::time::timeout(
                std::time::Duration::from_secs(2),
                client.get(format!("http://{address}")).send(),
            )
            .await
            .expect("runtime B must not hang on runtime A's pooled connection")
            .unwrap();
            assert_eq!(response.text().await.unwrap(), "ok");
        });
        assert!(connection_count.load(Ordering::SeqCst) > before_rt_b);

        // Clients constructed *outside* any Tokio runtime must also stay isolated
        // when executed on separate runtimes A and B.
        let outside_a = create_http_client(&cfg).unwrap();
        let outside_b = create_http_client(&cfg).unwrap();
        let before_outside_a = connection_count.load(Ordering::SeqCst);
        rt_a.block_on(async {
            let response = outside_a
                .get(format!("http://{address}"))
                .send()
                .await
                .unwrap();
            assert_eq!(response.text().await.unwrap(), "ok");
        });
        assert!(connection_count.load(Ordering::SeqCst) > before_outside_a);

        let before_outside_b = connection_count.load(Ordering::SeqCst);
        rt_b.block_on(async {
            let response = tokio::time::timeout(
                std::time::Duration::from_secs(2),
                outside_b.get(format!("http://{address}")).send(),
            )
            .await
            .expect("outside-constructed client on runtime B must not hang on runtime A's pool")
            .unwrap();
            assert_eq!(response.text().await.unwrap(), "ok");
        });
        assert!(connection_count.load(Ordering::SeqCst) > before_outside_b);
        drop(rt_a);
        drop(rt_b);

        server.abort();
    }

    #[tokio::test]
    async fn pool_idle_timeout_evicts_idle_connection() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let connection_count = Arc::new(AtomicUsize::new(0));
        let server_count = Arc::clone(&connection_count);
        let server = tokio::spawn(async move {
            loop {
                let (socket, _) = listener.accept().await.unwrap();
                server_count.fetch_add(1, Ordering::Relaxed);
                tokio::spawn(serve_connection(socket));
            }
        });

        let client = super::native::build_client_with_key(super::native::ClientCacheKey {
            pid: std::process::id(),
            enable_connection_pooling: true,
            connect_timeout_ms: Some(1_000),
            danger_accept_invalid_certs: false,
            pool_idle_timeout_ms: 80,
            tcp_keepalive_ms: 15_000,
            max_dns_addrs: 2,
        })
        .unwrap();

        let r1 = client.get(format!("http://{address}")).send().await.unwrap();
        assert_eq!(r1.text().await.unwrap(), "ok");
        assert_eq!(connection_count.load(Ordering::Relaxed), 1);

        // Wait past the 80ms idle timeout; hyper should evict the idle socket.
        tokio::time::sleep(std::time::Duration::from_millis(160)).await;

        let r2 = client.get(format!("http://{address}")).send().await.unwrap();
        assert_eq!(r2.text().await.unwrap(), "ok");
        assert_eq!(connection_count.load(Ordering::Relaxed), 2);
        server.abort();
    }
}
