# baml-grotto

Unofficial, independent fork of [BoundaryML/baml0](https://github.com/BoundaryML/baml0) (`0.226.3`), maintained by Grotto for internal production use. It provides a drop-in `baml_py` Python runtime and `baml-cli` with production hardening fixes and free-threaded Python (`3.14t`) wheel support.

> **Note:** Not affiliated with or endorsed by BoundaryML. This repository is **closed to external contributions** (no external issues or pull requests). External users should use upstream [BoundaryML/baml](https://github.com/BoundaryML/baml) / `baml-py`.

## Included fixes over `baml-py==0.226.3`

1. **Multi-IP DNS `connect_timeout` cap:** Caps resolved IPs per host (default 2, interleaving IPv4/IPv6; configurable via `BAML_HTTP_MAX_DNS_ADDRS`) so `reqwest` / `hyper-util` does not divide `connect_timeout` across 10–16 DNS records.
2. **HTTP connection pooling hardening & client caching:** Without pooling, LLM clients with the same HTTP config share one `reqwest::Client`. With pooling, each LLM client in the BAML files keeps its own connections, the same as upstream, so a dead connection cannot fail both a call and its fallback (`0.226.3.post1` and `post2` shared them: do not use pooling with those versions). It closes idle connections after 30s instead of 90s (`BAML_HTTP_POOL_IDLE_TIMEOUT_MS`), sends HTTP/2 pings on idle connections too, and waits 10s for a ping answer. TCP keepalive stays at 15s, the same as upstream, and is now tunable via `BAML_HTTP_TCP_KEEPALIVE_MS`.
3. **GCE metadata probe timeout & opt-out:** Wraps `gcp_auth::MetadataServiceAccount::new()` with a 2s timeout (`BAML_GCP_METADATA_TIMEOUT_MS`) and adds `BAML_GCP_DISABLE_METADATA_SERVER=1` opt-out so keyless WIF containers on GCP do not stall.
4. **`BamlTracer::start_call` race & global mutex poisoning fix (`BoundaryML/baml#3424`):** Stores `FunctionStart` before exposing call IDs to collectors and drops the `BAML_TRACER` mutex guard before panicking on missing logs.
5. **Single Tokio runtime & no idle Rayon pool:** Unifies `BamlRuntime` and `pyo3-async-runtimes` onto one shared Tokio runtime and removes the import-time Rayon validation pool.
6. **Free-threaded Python (`cp314t`) support:** Upgraded to PyO3 `0.30` with `gil_used = false`, publishing both `abi3` (Python 3.10+) and `cp314t` wheels.
7. **Generated clients match upstream:** `baml-cli generate` writes `0.226.3` into Python and TypeScript clients, the same as `baml-py` and `@boundaryml/baml`. `baml_py.baml_py.get_version()` still returns the fork version (`0.226.3+grotto.N`). Clients generated with `0.226.3.post1` contain `0.226.3+grotto.1`: generate them again once.

## Supported wheels

Prebuilt wheels (`cp310-abi3` for GIL Python 3.10+ and `cp314-cp314t` for free-threaded Python 3.14t; no sdist):
- Linux `x86_64` (`manylinux_2_28`)
- Linux `aarch64` (`manylinux_2_28`)
- macOS `arm64`

## License

Apache-2.0 (same as upstream `BoundaryML/baml0`).
