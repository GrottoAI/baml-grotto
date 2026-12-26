"""End-to-end smoke tests for baml-grotto wheels (GIL abi3 and free-threaded cp314t)."""

from __future__ import annotations

import asyncio
import json
import os
import pathlib
import subprocess
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

import baml_py
from baml_py.baml_py import get_version
from baml_py.safe_import import EnsureBamlPyImport


class CountingFakeOpenAI(BaseHTTPRequestHandler):
    accepted_connections = 0
    _conn_lock = threading.Lock()

    def setup(self):
        super().setup()
        with self._conn_lock:
            type(self).accepted_connections += 1

    def do_POST(self):
        length = int(self.headers.get("content-length", 0))
        self.rfile.read(length)
        body = json.dumps(
            {
                "id": "chatcmpl-fake",
                "object": "chat.completion",
                "created": 0,
                "model": "fake-model",
                "choices": [
                    {
                        "index": 0,
                        "message": {"role": "assistant", "content": "ok"},
                        "finish_reason": "stop",
                    }
                ],
                "usage": {"prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2},
            }
        ).encode()
        self.send_response(200)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(body)))
        self.send_header("connection", "keep-alive")
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *args):
        pass


class ReusableServer(ThreadingHTTPServer):
    allow_reuse_address = True
    # The default of 5 is less than the 8 connections that the threaded test opens at once. On a slow machine the
    # kernel then drops one, and its retry comes after connect_timeout_ms.
    request_queue_size = 128


def start_fake_server():
    class Handler(CountingFakeOpenAI):
        protocol_version = "HTTP/1.1"
        accepted_connections = 0
        _conn_lock = threading.Lock()

    server = ReusableServer(("127.0.0.1", 0), Handler)
    t = threading.Thread(target=server.serve_forever, daemon=True)
    t.start()
    return server, Handler, server.server_address[1]


def make_baml_src(port: int, pooling: bool) -> str:
    pooling_str = "true" if pooling else "false"
    return f"""
client<llm> Fake {{
  provider openai-generic
  options {{
    base_url "http://127.0.0.1:{port}/v1"
    model "fake-model"
    api_key "not-a-real-key"
    http {{
      enable_connection_pooling {pooling_str}
      connect_timeout_ms 1000
      request_timeout_ms 5000
    }}
  }}
}}

function Ping(items: string[]) -> string {{
  client Fake
  prompt #"
    Count {{{{ items | length }}}} items.
  "#
}}
"""


async def test_version_and_cli() -> None:
    version = get_version()
    assert version == "0.226.3+grotto.3", f"unexpected version: {version}"
    with EnsureBamlPyImport("0.226.3") as e:
        e.raise_if_incompatible_version("0.226.3")

    res = subprocess.run(
        [sys.executable, "-c", "import sys, baml_py; sys.argv=['baml-cli','--version']; sys.exit(baml_py.invoke_runtime_cli())"],
        capture_output=True,
        text=True,
        check=False,
    )
    assert res.returncode == 0, f"baml-cli --version failed: {res.stdout} {res.stderr}"
    print(f"OK version={version} cli={res.stdout.strip() or res.stderr.strip()}")


async def test_generated_clients_match_the_upstream_version() -> None:
    """Projects also generate with the npm package @boundaryml/baml 0.226.3, and compare the output."""
    generators = "".join(
        f"""
generator {name} {{
  output_type "{output_type}"
  output_dir "../{name}"
  version "0.226.3"
}}
"""
        for name, output_type in (("py", "python/pydantic"), ("ts", "typescript"))
    )
    with tempfile.TemporaryDirectory() as directory:
        root = pathlib.Path(directory)
        (root / "baml_src").mkdir()
        (root / "baml_src" / "main.baml").write_text(make_baml_src(1, False) + generators)
        res = subprocess.run(
            [
                sys.executable,
                "-c",
                "import sys, baml_py; sys.argv=['baml-cli','generate','--from',sys.argv[1]]; sys.exit(baml_py.invoke_runtime_cli())",
                str(root / "baml_src"),
            ],
            capture_output=True,
            text=True,
            check=False,
        )
        assert res.returncode == 0, f"baml-cli generate failed: {res.stdout} {res.stderr}"
        init = (root / "py" / "baml_client" / "__init__.py").read_text()
        index = (root / "ts" / "baml_client" / "index.ts").read_text()
    assert '__version__ = "0.226.3"\n' in init, init[:600]
    assert 'export const version = "0.226.3";' in index, index[:1500]
    assert "grotto" not in init + index
    print("OK generated_clients_match_the_upstream_version")


async def test_gil_status() -> None:
    is_gil_enabled = getattr(sys, "_is_gil_enabled", None)
    if is_gil_enabled is not None:
        gil = is_gil_enabled()
        print(f"OK sys._is_gil_enabled()={gil}")
        if os.environ.get("EXPECT_FREE_THREADED") == "1":
            assert gil is False, "importing baml_py re-enabled the GIL on free-threaded Python!"


async def test_connection_pooling() -> None:
    for pooling, expected_conns in [(False, 3), (True, 1)]:
        server, handler, port = start_fake_server()
        try:
            rt = baml_py.BamlRuntime.from_files(
                "baml_src", {"main.baml": make_baml_src(port, pooling)}, {}
            )
            ctx = rt.create_context_manager()
            for _ in range(3):
                out = await rt.call_function(
                    "Ping", {"items": ["a"]}, ctx, None, None, [], {}, None, None, None
                )
                assert out.is_ok(), f"call_function failed: {out}"
            assert (
                handler.accepted_connections == expected_conns
            ), f"pooling={pooling}: expected {expected_conns} connections, got {handler.accepted_connections}"
            print(f"OK pooling={pooling} connections={handler.accepted_connections}")
        finally:
            server.shutdown()
            server.server_close()


async def test_collector_start_call_race() -> None:
    server, _, port = start_fake_server()
    try:
        rt = baml_py.BamlRuntime.from_files(
            "baml_src", {"main.baml": make_baml_src(port, True)}, {}
        )
        ctx = rt.create_context_manager()
        collector = baml_py.Collector("smoke")
        items = [f"s{i}" for i in range(100_000)]

        stop = threading.Event()
        errors: list[str] = []

        def reader():
            try:
                while not stop.is_set():
                    logs = collector.logs
                    if logs:
                        _ = logs[0].timing
                        _ = logs[-1].timing
            except BaseException as exc:  # noqa: BLE001
                errors.append(f"{type(exc).__name__}: {exc}")

        t = threading.Thread(target=reader, daemon=True)
        t.start()

        async def one_call():
            call_ctx = rt.create_context_manager()
            out = await rt.call_function(
                "Ping", {"items": items}, call_ctx, None, None, [collector], {}, None, None, None
            )
            assert out.is_ok(), f"collector call failed: {out}"

        await asyncio.gather(*(one_call() for _ in range(10)))
        stop.set()
        t.join(timeout=5)
        assert not t.is_alive(), "collector reader thread stalled"
        assert not errors, f"collector reader hit errors: {errors}"
        assert len(collector.logs) == 10, f"expected 10 logs, got {len(collector.logs)}"
        print(f"OK collector_race logs={len(collector.logs)}")
    finally:
        server.shutdown()
        server.server_close()


async def test_thread_count_single_tokio_no_rayon() -> None:
    # Measure OS threads in a clean child process (no ThreadingHTTPServer threads)
    # with TOKIO_WORKER_THREADS=2 after both sync runtime init and async call_function.
    server, _, port = start_fake_server()
    try:
        child_code = f"""
import asyncio, os, subprocess, sys, baml_py
src = {make_baml_src(port, True)!r}
rt = baml_py.BamlRuntime.from_files("baml_src", {{"main.baml": src}}, {{}})
ctx = rt.create_context_manager()
async def go():
    await rt.call_function("Ping", {{"items": ["a"]}}, ctx, None, None, [], {{}}, None, None, None)
asyncio.run(go())
if sys.platform == "linux":
    n = len(os.listdir("/proc/self/task"))
else:
    out = subprocess.check_output(["ps", "-M", "-p", str(os.getpid())], text=True)
    n = len(out.strip().splitlines()) - 1
print(n)
"""
        env = os.environ.copy()
        env["TOKIO_WORKER_THREADS"] = "2"
        env["BAML_LOG"] = "off"
        out = subprocess.check_output([sys.executable, "-c", child_code], env=env, text=True)
        n_threads = int(out.strip().splitlines()[-1])
        print(f"OK clean_child_os_threads={n_threads} (TOKIO_WORKER_THREADS=2)")
        # Main thread + 2 Tokio workers + 1-2 blocking/runtime helper threads.
        # Before unification (2 Tokio runtimes + Rayon on 10-16 cores), this was 15-35+.
        assert n_threads <= 8, f"unexpectedly high thread count: {n_threads}"
    finally:
        server.shutdown()
        server.server_close()


async def test_multithreaded_sync_calls() -> None:
    server, _, port = start_fake_server()
    try:
        rt = baml_py.BamlRuntime.from_files(
            "baml_src", {"main.baml": make_baml_src(port, True)}, {}
        )
        errors: list[str] = []

        def worker(idx: int) -> None:
            try:
                ctx = rt.create_context_manager()
                for _ in range(5):
                    out = rt.call_function_sync(
                        "Ping", {"items": [f"w{idx}"]}, ctx, None, None, [], {}, None, None, None
                    )
                    assert out.is_ok(), f"sync call failed: {out}"
            except BaseException as exc:  # noqa: BLE001
                errors.append(f"worker {idx}: {type(exc).__name__}: {exc}")

        threads = [threading.Thread(target=worker, args=(i,)) for i in range(8)]
        for t in threads:
            t.start()
        for t in threads:
            t.join(timeout=30)
            assert not t.is_alive(), "multithreaded sync worker stalled"
        assert not errors, f"multithreaded sync errors: {errors}"
        print("OK multithreaded_sync 8x5=40 calls")
    finally:
        server.shutdown()
        server.server_close()


async def test_abort_controller_and_flush() -> None:
    server, handler, port = start_fake_server()
    try:
        rt = baml_py.BamlRuntime.from_files(
            "baml_src", {"main.baml": make_baml_src(port, False)}, {}
        )
        # 1. Already-aborted controller cancels immediately without hitting HTTP.
        ac = baml_py.AbortController()
        ac.abort()
        assert ac.aborted is True
        out = rt.call_function_sync(
            "Ping", {"items": ["a"]}, rt.create_context_manager(), None, None, [], {}, None, ac, None
        )
        assert not out.is_ok(), "expected already-aborted call to fail"
        assert "cancel" in str(out).lower(), f"expected Cancelled result, got: {out}"
        assert handler.accepted_connections == 0, (
            f"already-aborted call should not open HTTP connections, got {handler.accepted_connections}"
        )

        # 2. One AbortController cancels multiple operations.
        ac2 = baml_py.AbortController()
        s1 = rt.stream_function_sync(
            "Ping", {"items": ["a"]}, None, rt.create_context_manager(), None, None, [], {}, None, None, ac2
        )
        s2 = rt.stream_function_sync(
            "Ping", {"items": ["b"]}, None, rt.create_context_manager(), None, None, [], {}, None, None, ac2
        )
        ac2.abort()
        for idx, s in enumerate((s1, s2), 1):
            res = s.done(rt.create_context_manager())
            assert not res.is_ok(), f"expected stream {idx} to be cancelled"
            assert "cancel" in str(res).lower(), f"stream {idx}: expected Cancelled, got: {res}"
        assert handler.accepted_connections == 0, (
            f"aborted streams should not open HTTP connections, got {handler.accepted_connections}"
        )

        # 3. flush() detaches GIL, completes promptly, and does NOT abort idle controllers.
        idle_ac = baml_py.AbortController()
        t0 = time.monotonic()
        rt.flush()
        assert time.monotonic() - t0 < 2.0, "rt.flush() took too long"
        assert idle_ac.aborted is False, "flush() must not abort an idle AbortController"
        ok_out = rt.call_function_sync(
            "Ping", {"items": ["a"]}, rt.create_context_manager(), None, None, [], {}, None, idle_ac, None
        )
        assert ok_out.is_ok(), f"idle controller failed after flush(): {ok_out}"
        print("OK abort_controller_and_flush")
    finally:
        server.shutdown()
        server.server_close()


async def main() -> None:
    t0 = time.monotonic()
    await test_version_and_cli()
    await test_generated_clients_match_the_upstream_version()
    await test_gil_status()
    await test_connection_pooling()
    await test_collector_start_call_race()
    await test_multithreaded_sync_calls()
    await test_abort_controller_and_flush()
    await test_thread_count_single_tokio_no_rayon()
    print(f"ALL SMOKE TESTS PASSED in {time.monotonic() - t0:.2f}s")


if __name__ == "__main__":
    asyncio.run(main())
