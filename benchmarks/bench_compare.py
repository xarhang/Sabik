#!/usr/bin/env python3
"""Multi-axis empirical benchmark comparing PyStrict (`pys`) against CPython,
raw C++20 (-O3), stacked Python tools (Pydantic/Mypy/ty/Pyright/Cython/Numba/Docker
when installed), and optional `x2`/`Pon` compiler slots (`PYS_BENCH_X2`, `PYS_BENCH_PON`).

Linux note: `/usr/bin/pon` is the PPP dial-up tool, NOT the Pon compiler. Pass
`PYS_BENCH_PON=/path/to/pon-compiler` explicitly if testing Pon.

Usage:
  python3 benchmarks/bench_compare.py
  python3 benchmarks/bench_compare.py --json
"""

from __future__ import annotations

import json
import os
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from typing import Any

PYS_BIN = os.environ.get("PYS_BIN", "./target/release/pys")
DOCKER_IMAGE = os.environ.get("PYS_BENCH_DOCKER_IMAGE", "python:3.13-slim")
ITERS = 2_000_000
INTERNAL_CALLS = 100_000
JSON_CALLS = 10_000

COMPUTE_PYS = f"""
import time

interface Point:
    x: float
    y: float
    weight: int

@pure
def sum_sq(n: int) -> int:
    acc = 0
    for i in range(n):
        acc += i * i
    return acc

@pure
def dot_f64(a: f64_array, b: f64_array) -> float:
    acc = 0.0
    for i in range(len(a)):
        acc += a[i] * b[i]
    return acc

@pure
def struct_loop(p: Point, reps: int) -> float:
    acc = 0.0
    for i in range(reps):
        acc += (p["x"] * p["x"] + p["y"] * p["y"]) * float(p["weight"])
    return acc

@pure
def overflow_pow(base: int, exp: int) -> int:
    acc = 1
    for i in range(exp):
        acc = acc * base
    return acc

def run_all() -> None:
    a = f64_array([0.5] * {ITERS})
    b = f64_array([2.0] * {ITERS})
    pt: Point = {{"x": 3.0, "y": 4.0, "weight": 2}}

    t0 = time.perf_counter(); r1 = sum_sq({ITERS}); t1 = (time.perf_counter() - t0) * 1000
    t0 = time.perf_counter(); r2 = dot_f64(a, b); t2 = (time.perf_counter() - t0) * 1000
    t0 = time.perf_counter(); r3 = struct_loop(pt, {ITERS}); t3 = (time.perf_counter() - t0) * 1000
    r_ov = overflow_pow(3, 45)
    print(f"COMPUTE sum_sq={{t1:.3f}} dot_f64={{t2:.3f}} struct_loop={{t3:.3f}} r1={{r1}} r2={{r2:.1f}} r3={{r3:.1f}} ov={{r_ov}}")

run_all()
"""

COMPUTE_PY = f"""
import array, time

def sum_sq(n: int) -> int:
    acc = 0
    for i in range(n):
        acc += i * i
    return acc

def dot_f64(a, b) -> float:
    acc = 0.0
    for i in range(len(a)):
        acc += a[i] * b[i]
    return acc

def struct_loop(p, reps: int) -> float:
    acc = 0.0
    for i in range(reps):
        acc += (p["x"] * p["x"] + p["y"] * p["y"]) * float(p["weight"])
    return acc

def overflow_pow(base: int, exp: int) -> int:
    acc = 1
    for _ in range(exp):
        acc = acc * base
    return acc

a = array.array("d", [0.5] * {ITERS})
b = array.array("d", [2.0] * {ITERS})
pt = {{"x": 3.0, "y": 4.0, "weight": 2}}

t0 = time.perf_counter(); r1 = sum_sq({ITERS}); t1 = (time.perf_counter() - t0) * 1000
t0 = time.perf_counter(); r2 = dot_f64(a, b); t2 = (time.perf_counter() - t0) * 1000
t0 = time.perf_counter(); r3 = struct_loop(pt, {ITERS}); t3 = (time.perf_counter() - t0) * 1000
r_ov = overflow_pow(3, 45)
print(f"COMPUTE sum_sq={{t1:.3f}} dot_f64={{t2:.3f}} struct_loop={{t3:.3f}} r1={{r1}} r2={{r2:.1f}} r3={{r3:.1f}} ov={{r_ov}}")
"""

RAW_CPP = f"""
#include <chrono>
#include <cstdint>
#include <iostream>
#include <vector>

struct Point {{ double x; double y; int64_t weight; }};

__attribute__((noinline))
int64_t sum_sq(int64_t n) {{
    int64_t acc = 0;
    for (int64_t i = 0; i < n; ++i) acc += i * i;
    return acc;
}}

__attribute__((noinline))
double dot_f64(const double* a, const double* b, size_t n) {{
    double acc = 0.0;
    for (size_t i = 0; i < n; ++i) acc += a[i] * b[i];
    return acc;
}}

__attribute__((noinline))
double struct_loop(Point p, int64_t reps) {{
    double acc = 0.0;
    for (int64_t i = 0; i < reps; ++i) {{
        acc += (p.x * p.x + p.y * p.y) * static_cast<double>(p.weight);
    }}
    return acc;
}}

__attribute__((noinline))
int64_t overflow_pow(int64_t base, int64_t exp) {{
    int64_t acc = 1;
    for (int64_t i = 0; i < exp; ++i) acc *= base;
    return acc;
}}

int main() {{
    const size_t N = {ITERS};
    std::vector<double> a(N, 0.5), b(N, 2.0);
    Point pt{{3.0, 4.0, 2}};

    auto ms = [](auto s, auto e) {{
        return std::chrono::duration<double, std::milli>(e - s).count();
    }};

    auto t0 = std::chrono::steady_clock::now();
    volatile int64_t r1 = sum_sq(static_cast<int64_t>(N));
    auto t1 = std::chrono::steady_clock::now();

    auto t2 = std::chrono::steady_clock::now();
    volatile double r2 = dot_f64(a.data(), b.data(), N);
    auto t3 = std::chrono::steady_clock::now();

    auto t4 = std::chrono::steady_clock::now();
    volatile double r3 = struct_loop(pt, static_cast<int64_t>(N));
    auto t5 = std::chrono::steady_clock::now();

    volatile int64_t r_ov = overflow_pow(3, 45);
    std::cout << "COMPUTE sum_sq=" << ms(t0, t1)
              << " dot_f64=" << ms(t2, t3)
              << " struct_loop=" << ms(t4, t5)
              << " r1=" << r1 << " r2=" << r2 << " r3=" << r3
              << " ov=" << r_ov << "\\n";
    return 0;
}}
"""

VALIDATION_PYS = f"""
import time

interface User:
    name: str
    age: int

def score(u: User) -> int:
    return u["age"] + len(u["name"])

def run_val() -> None:
    u: User = {{"name": "Somsak", "age": 28}}
    raw: str = '{{"name": "Somsak", "age": 28}}'

    t0 = time.perf_counter()
    acc = 0
    for _ in range({INTERNAL_CALLS}):
        acc += score(u)
    t_internal = (time.perf_counter() - t0) * 1000

    t0 = time.perf_counter()
    acc2 = 0
    for _ in range({JSON_CALLS}):
        parsed: User = parse_json[User](raw)
        acc2 += parsed["age"]
    t_json = (time.perf_counter() - t0) * 1000
    print(f"VAL internal={{t_internal:.3f}} json={{t_json:.3f}} acc={{acc}} acc2={{acc2}}")

run_val()
"""

VALIDATION_PY = f"""
import json, time

def _check_user(u: object) -> dict:
    if not isinstance(u, dict):
        raise TypeError("expected dict")
    if not isinstance(u.get("name"), str) or not isinstance(u.get("age"), int) or isinstance(u.get("age"), bool):
        raise TypeError("invalid User")
    return u

def score(u: dict) -> int:
    u = _check_user(u)
    return u["age"] + len(u["name"])

u = {{"name": "Somsak", "age": 28}}
raw = '{{"name": "Somsak", "age": 28}}'

t0 = time.perf_counter()
acc = 0
for _ in range({INTERNAL_CALLS}):
    acc += score(u)
t_internal = (time.perf_counter() - t0) * 1000

t0 = time.perf_counter()
acc2 = 0
for _ in range({JSON_CALLS}):
    parsed = _check_user(json.loads(raw))
    acc2 += parsed["age"]
t_json = (time.perf_counter() - t0) * 1000
print(f"VAL internal={{t_internal:.3f}} json={{t_json:.3f}} acc={{acc}} acc2={{acc2}}")
"""

TYPECHECK_SAMPLE_PY = """
from typing import TypedDict

class Point(TypedDict):
    x: float
    y: float
    weight: int

def sum_sq(n: int) -> int:
    acc: int = 0
    for i in range(n):
        acc += i * i
    return acc

def format_point(p: Point) -> str:
    return f"{p['x']},{p['y']}:{p['weight']}"
"""


def parse_kv(stdout: str, prefix: str) -> dict[str, str]:
    for line in stdout.splitlines():
        if line.startswith(prefix + " "):
            out: dict[str, str] = {}
            for tok in line.split()[1:]:
                k, v = tok.split("=", 1)
                out[k] = v
            return out
    raise RuntimeError(f"Missing {prefix} line in stdout:\n{stdout}")


def has_module(mod: str) -> bool:
    r = subprocess.run(
        [sys.executable, "-c", f"import {mod}"],
        capture_output=True,
        text=True,
    )
    return r.returncode == 0


def time_cmd_ms(cmd: list[str], env: dict[str, str] | None = None, input_text: str | None = None, repeats: int = 3) -> float:
    samples = []
    for _ in range(repeats):
        t0 = time.perf_counter()
        subprocess.run(
            cmd,
            env=env,
            input=input_text,
            text=True,
            capture_output=True,
            check=True,
        )
        samples.append((time.perf_counter() - t0) * 1000)
    return statistics.median(samples)


def run_suite_compute(td: str) -> dict[str, Any]:
    res: dict[str, Any] = {"iters": ITERS, "runners": {}}
    pys_file = os.path.join(td, "compute.pys")
    py_file = os.path.join(td, "compute.py")
    with open(pys_file, "w") as f:
        f.write(COMPUTE_PYS)
    with open(py_file, "w") as f:
        f.write(COMPUTE_PY)

    # CPython
    py_out = subprocess.run([sys.executable, py_file], capture_output=True, text=True, check=True)
    py_kv = parse_kv(py_out.stdout, "COMPUTE")
    py_ov = py_kv["ov"]
    res["expected_overflow_pow_3_45"] = py_ov
    res["runners"]["cpython"] = {
        "sum_sq_ms": float(py_kv["sum_sq"]),
        "dot_f64_ms": float(py_kv["dot_f64"]),
        "struct_loop_ms": float(py_kv["struct_loop"]),
        "overflow_exact": True,
    }

    # PyStrict cold & warm (isolated cache dir)
    cold_cache = os.path.join(td, "pys_cache_cold")
    env_cold = os.environ.copy()
    env_cold["PYS_CACHE_DIR"] = cold_cache
    t0 = time.perf_counter()
    cold_out = subprocess.run([PYS_BIN, "run", pys_file], env=env_cold, capture_output=True, text=True, check=True)
    cold_wall_ms = (time.perf_counter() - t0) * 1000
    cold_kv = parse_kv(cold_out.stdout, "COMPUTE")
    res["runners"]["pystrict_cold"] = {
        "wall_total_ms": round(cold_wall_ms, 2),
        "sum_sq_ms": float(cold_kv["sum_sq"]),
        "dot_f64_ms": float(cold_kv["dot_f64"]),
        "struct_loop_ms": float(cold_kv["struct_loop"]),
        "overflow_exact": cold_kv["ov"] == py_ov,
    }

    warm_out = subprocess.run([PYS_BIN, "run", pys_file], env=env_cold, capture_output=True, text=True, check=True)
    warm_kv = parse_kv(warm_out.stdout, "COMPUTE")
    res["runners"]["pystrict_warm"] = {
        "sum_sq_ms": float(warm_kv["sum_sq"]),
        "dot_f64_ms": float(warm_kv["dot_f64"]),
        "struct_loop_ms": float(warm_kv["struct_loop"]),
        "overflow_exact": warm_kv["ov"] == py_ov,
    }

    # Raw C++20 -O3
    if shutil.which("g++"):
        cpp_file = os.path.join(td, "compute.cpp")
        cpp_bin = os.path.join(td, "compute_cpp")
        with open(cpp_file, "w") as f:
            f.write(RAW_CPP)
        t0 = time.perf_counter()
        subprocess.run(
            ["g++", "-std=c++20", "-O3", "-ffp-contract=off", cpp_file, "-o", cpp_bin],
            capture_output=True,
            text=True,
            check=True,
        )
        cpp_compile_ms = (time.perf_counter() - t0) * 1000
        cpp_out = subprocess.run([cpp_bin], capture_output=True, text=True, check=True)
        cpp_kv = parse_kv(cpp_out.stdout, "COMPUTE")
        res["runners"]["raw_cpp20"] = {
            "compile_ms": round(cpp_compile_ms, 2),
            "sum_sq_ms": float(cpp_kv["sum_sq"]),
            "dot_f64_ms": float(cpp_kv["dot_f64"]),
            "struct_loop_ms": float(cpp_kv["struct_loop"]),
            "overflow_value": cpp_kv["ov"],
            "overflow_exact": cpp_kv["ov"] == py_ov,
        }
    else:
        res["runners"]["raw_cpp20"] = {"status": "not installed"}

    # Optional Cython (if installed in current Python env)
    if has_module("cython"):
        pyx_code = f"""
import array, time
def sum_sq(long long n):
    cdef long long i, acc = 0
    for i in range(n):
        acc += i * i
    return acc

def dot_f64(double[::1] a, double[::1] b):
    cdef Py_ssize_t i, n = a.shape[0]
    cdef double acc = 0.0
    for i in range(n):
        acc += a[i] * b[i]
    return acc

def struct_loop(double x, double y, long long weight, long long reps):
    cdef long long i
    cdef double acc = 0.0
    for i in range(reps):
        acc += (x * x + y * y) * <double>weight
    return acc

def overflow_pow(long long base, long long exp):
    cdef long long i, acc = 1
    for i in range(exp):
        acc = acc * base
    return acc
"""
        cy_dir = os.path.join(td, "cy")
        os.makedirs(cy_dir, exist_ok=True)
        with open(os.path.join(cy_dir, "k.pyx"), "w") as f:
            f.write(pyx_code)
        with open(os.path.join(cy_dir, "setup.py"), "w") as f:
            f.write("from setuptools import setup\nfrom Cython.Build import cythonize\nsetup(ext_modules=cythonize('k.pyx', language_level=3, quiet=True))\n")
        t0 = time.perf_counter()
        build = subprocess.run([sys.executable, "setup.py", "build_ext", "--inplace"], cwd=cy_dir, capture_output=True, text=True)
        cy_compile_ms = (time.perf_counter() - t0) * 1000
        if build.returncode == 0:
            run_cy = subprocess.run(
                [
                    sys.executable,
                    "-c",
                    f"import array, time, k; a=array.array('d',[0.5]*{ITERS}); b=array.array('d',[2.0]*{ITERS}); "
                    f"t0=time.perf_counter(); r1=k.sum_sq({ITERS}); t1=(time.perf_counter()-t0)*1000; "
                    f"t0=time.perf_counter(); r2=k.dot_f64(a,b); t2=(time.perf_counter()-t0)*1000; "
                    f"t0=time.perf_counter(); r3=k.struct_loop(3.0,4.0,2,{ITERS}); t3=(time.perf_counter()-t0)*1000; "
                    f"ov=k.overflow_pow(3,45); print(f'COMPUTE sum_sq={{t1:.3f}} dot_f64={{t2:.3f}} struct_loop={{t3:.3f}} ov={{ov}}')",
                ],
                cwd=cy_dir,
                capture_output=True,
                text=True,
                check=True,
            )
            cy_kv = parse_kv(run_cy.stdout, "COMPUTE")
            res["runners"]["cython"] = {
                "compile_ms": round(cy_compile_ms, 2),
                "sum_sq_ms": float(cy_kv["sum_sq"]),
                "dot_f64_ms": float(cy_kv["dot_f64"]),
                "struct_loop_ms": float(cy_kv["struct_loop"]),
                "overflow_value": cy_kv["ov"],
                "overflow_exact": cy_kv["ov"] == py_ov,
            }
        else:
            res["runners"]["cython"] = {"status": "build failed", "error": build.stderr[-300:]}
    else:
        res["runners"]["cython"] = {"status": "not installed"}

    # Auto-detect Numba, x2, Pon (ignoring Linux PPP `/usr/bin/pon`)
    res["runners"]["numba"] = {"status": "installed" if has_module("numba") else "not installed"}
    for label, env_key, auto_path in [
        ("x2", "PYS_BENCH_X2", shutil.which("x2")),
        ("pon", "PYS_BENCH_PON", None),
    ]:
        exe = os.environ.get(env_key) or auto_path
        if not exe:
            note = "not installed (PYS_BENCH_PON unset; /usr/bin/pon is PPP)" if label == "pon" else "not installed"
            res["runners"][label] = {"status": note}
            continue
        t0 = time.perf_counter()
        run_ext = subprocess.run([exe, "run", py_file], capture_output=True, text=True, timeout=60)
        wall_ms = (time.perf_counter() - t0) * 1000
        if run_ext.returncode == 0 and "COMPUTE " in run_ext.stdout:
            kv = parse_kv(run_ext.stdout, "COMPUTE")
            res["runners"][label] = {
                "wall_ms": round(wall_ms, 2),
                "sum_sq_ms": float(kv["sum_sq"]),
                "dot_f64_ms": float(kv["dot_f64"]),
                "struct_loop_ms": float(kv["struct_loop"]),
                "overflow_exact": kv["ov"] == py_ov,
            }
        else:
            # Retry minimal pure-Python loop subset without `array.array`
            pure_py = os.path.join(td, f"{label}_pure.py")
            with open(pure_py, "w") as f:
                f.write(
                    f"import time\n"
                    f"def sum_sq(n):\n    acc=0\n    for i in range(n): acc+=i*i\n    return acc\n"
                    f"def struct_loop(p, reps):\n    acc=0.0\n    for _ in range(reps): acc+=(p['x']*p['x']+p['y']*p['y'])*float(p['weight'])\n    return acc\n"
                    f"def overflow_pow(b, e):\n    acc=1\n    for _ in range(e): acc*=b\n    return acc\n"
                    f"pt={{'x':3.0,'y':4.0,'weight':2}}\n"
                    f"t0=time.perf_counter(); r1=sum_sq({ITERS}); t1=(time.perf_counter()-t0)*1000\n"
                    f"t0=time.perf_counter(); r3=struct_loop(pt,{ITERS}); t3=(time.perf_counter()-t0)*1000\n"
                    f"ov=overflow_pow(3,45)\n"
                    f"print('PURE', t1, t3, ov)\n"
                )
            run_pure = subprocess.run([exe, "run", pure_py], capture_output=True, text=True, timeout=60)
            res["runners"][label] = {
                "status": "ran_pure_subset" if run_pure.returncode == 0 else "failed",
                "stdout": run_pure.stdout.strip()[:300],
                "stderr": (run_ext.stderr.strip() or run_pure.stderr.strip())[:300],
            }
    res["runners"]["mojo"] = {"status": f"found:{shutil.which('mojo')}" if shutil.which("mojo") else "not installed"}
    return res


def run_suite_validation(td: str) -> dict[str, Any]:
    res: dict[str, Any] = {"internal_calls": INTERNAL_CALLS, "json_calls": JSON_CALLS, "runners": {}}
    vpys = os.path.join(td, "val.pys")
    vpy = os.path.join(td, "val.py")
    with open(vpys, "w") as f:
        f.write(VALIDATION_PYS)
    with open(vpy, "w") as f:
        f.write(VALIDATION_PY)

    py_out = subprocess.run([sys.executable, vpy], capture_output=True, text=True, check=True)
    py_kv = parse_kv(py_out.stdout, "VAL")
    res["runners"]["cpython_manual_check"] = {
        "internal_ms": float(py_kv["internal"]),
        "json_ms": float(py_kv["json"]),
    }

    pys_out = subprocess.run([PYS_BIN, "run", vpys], capture_output=True, text=True, check=True)
    pys_kv = parse_kv(pys_out.stdout, "VAL")
    res["runners"]["pystrict_default"] = {
        "internal_ms": float(pys_kv["internal"]),
        "json_ms": float(pys_kv["json"]),
    }

    emb = subprocess.run([PYS_BIN, "run", "--embedded", vpys], capture_output=True, text=True)
    if emb.returncode == 0:
        emb_kv = parse_kv(emb.stdout, "VAL")
        res["runners"]["pystrict_embedded_serde"] = {
            "internal_ms": float(emb_kv["internal"]),
            "json_ms": float(emb_kv["json"]),
        }
    else:
        res["runners"]["pystrict_embedded_serde"] = {"status": "failed", "stderr": emb.stderr[-200:]}

    if has_module("pydantic"):
        pyd_code = f"""
import time
from pydantic import BaseModel

class User(BaseModel):
    name: str
    age: int

def score(u: User) -> int:
    return u.age + len(u.name)

raw = '{{"name": "Somsak", "age": 28}}'
data = {{"name": "Somsak", "age": 28}}

t0 = time.perf_counter()
acc = 0
for _ in range({INTERNAL_CALLS}):
    acc += score(User.model_validate(data))
t_internal = (time.perf_counter() - t0) * 1000

t0 = time.perf_counter()
acc2 = 0
for _ in range({JSON_CALLS}):
    acc2 += User.model_validate_json(raw).age
t_json = (time.perf_counter() - t0) * 1000
print(f"VAL internal={{t_internal:.3f}} json={{t_json:.3f}} acc={{acc}} acc2={{acc2}}")
"""
        pyd_out = subprocess.run([sys.executable, "-c", pyd_code], capture_output=True, text=True, check=True)
        pyd_kv = parse_kv(pyd_out.stdout, "VAL")
        res["runners"]["pydantic_v2"] = {
            "internal_ms": float(pyd_kv["internal"]),
            "json_ms": float(pyd_kv["json"]),
        }
    else:
        res["runners"]["pydantic_v2"] = {"status": "not installed"}
    return res


def run_suite_ai_latency(td: str) -> dict[str, Any]:
    res: dict[str, Any] = {"runners": {}}
    sample = os.path.join(td, "sample.py")
    with open(sample, "w") as f:
        f.write(TYPECHECK_SAMPLE_PY)

    res["runners"]["pys_check_json_ms"] = round(time_cmd_ms([PYS_BIN, "check", sample, "--json"], repeats=3), 2)
    res["runners"]["pys_check_stdin_ms"] = round(
        time_cmd_ms([PYS_BIN, "check", "--stdin", "--as", "sample.pys", "--json"], input_text=TYPECHECK_SAMPLE_PY, repeats=3),
        2,
    )
    res["runners"]["pys_explain_json_ms"] = round(time_cmd_ms([PYS_BIN, "explain", sample, "--json"], repeats=3), 2)

    # Persistent `pys mcp` check_virtual round-trip in RAM
    proc = subprocess.Popen([PYS_BIN, "mcp"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
    try:
        assert proc.stdin and proc.stdout
        init_req = {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2024-11-05"}}
        proc.stdin.write(json.dumps(init_req) + "\n")
        proc.stdin.flush()
        proc.stdout.readline()

        samples = []
        for idx in range(2, 7):
            req = {
                "jsonrpc": "2.0",
                "id": idx,
                "method": "tools/call",
                "params": {
                    "name": "check_virtual",
                    "arguments": {"path": "sample.pys", "source": TYPECHECK_SAMPLE_PY},
                },
            }
            t0 = time.perf_counter()
            proc.stdin.write(json.dumps(req) + "\n")
            proc.stdin.flush()
            resp = proc.stdout.readline()
            samples.append((time.perf_counter() - t0) * 1000)
            assert resp.strip()
        res["runners"]["pys_mcp_check_virtual_ram_ms"] = round(statistics.median(samples), 3)
    finally:
        proc.terminate()
        proc.wait(timeout=5)

    for tool, args in [("mypy", [sample]), ("ty", ["check", sample]), ("pyright", [sample])]:
        exe = shutil.which(tool)
        if exe:
            res["runners"][f"{tool}_ms"] = round(time_cmd_ms([exe, *args], repeats=3), 2)
        else:
            res["runners"][f"{tool}_ms"] = "not installed"
    return res


def run_suite_sandbox(td: str) -> dict[str, Any]:
    res: dict[str, Any] = {}
    tiny = os.path.join(td, "tiny.py")
    with open(tiny, "w") as f:
        f.write("print(1)\n")

    if os.path.exists(PYS_BIN):
        res["pys_sandbox_median_ms"] = round(time_cmd_ms([PYS_BIN, "run", "--sandbox", tiny], repeats=5), 2)
    else:
        res["pys_sandbox_median_ms"] = "not installed"

    if shutil.which("docker"):
        img_check = subprocess.run(["docker", "image", "inspect", DOCKER_IMAGE], capture_output=True)
        if img_check.returncode == 0:
            res["docker_image"] = DOCKER_IMAGE
            res["docker_sandbox_median_ms"] = round(
                time_cmd_ms(
                    ["docker", "run", "--rm", "--network=none", "--read-only", DOCKER_IMAGE, "python3", "-c", "print(1)"],
                    repeats=5,
                ),
                2,
            )
        else:
            res["docker_sandbox_median_ms"] = f"image not cached: {DOCKER_IMAGE}"
    else:
        res["docker_sandbox_median_ms"] = "not installed"
    return res


def main() -> None:
    as_json = "--json" in sys.argv
    if not os.path.exists(PYS_BIN):
        raise SystemExit(f"PYS_BIN not found: {PYS_BIN} (run cargo build --release first)")

    with tempfile.TemporaryDirectory() as td:
        report: dict[str, Any] = {
            "python": sys.version.splitlines()[0],
            "pys_bin": PYS_BIN,
            "compute": run_suite_compute(td),
            "validation": run_suite_validation(td),
            "ai_latency": run_suite_ai_latency(td),
            "sandbox": run_suite_sandbox(td),
        }

    if as_json:
        print(json.dumps(report, indent=2))
        return

    print(f"Python: {report['python']} | PYS_BIN: {report['pys_bin']}\n")
    print("=== Suite 1: Compute & Struct Loops (2,000,000 iters) ===")
    for name, data in report["compute"]["runners"].items():
        print(f"  {name:24s} -> {data}")

    print("\n=== Suite 2: Validation & JSON Boundary ===")
    for name, data in report["validation"]["runners"].items():
        print(f"  {name:24s} -> {data}")

    print("\n=== Suite 3: Static Check & AI Feedback Latency ===")
    for name, data in report["ai_latency"]["runners"].items():
        print(f"  {name:30s} -> {data}")

    print("\n=== Suite 4: Sandbox Startup Latency (5-run median) ===")
    for name, data in report["sandbox"].items():
        print(f"  {name:28s} -> {data}")


if __name__ == "__main__":
    main()
