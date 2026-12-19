---
name: Bug report
about: Report a bug in Sabik (`sabik`)
title: "[Bug]: "
labels: bug
assignees: ""
---

## Summary
A clear description of what went wrong.

## Minimal Reproducer
Paste the smallest `.pys` or `.py` file that triggers the issue:

```python
# repro.pys
```

## Command & Output
```bash
sabik check repro.pys --json
# or
sabik run repro.pys
```

Expected behavior:
Actual behavior / stderr / JSON output:

## Environment
- OS & Kernel: (e.g., `uname -a`)
- `pys` version / commit: (e.g., `sabik --version` or `git rev-parse --short HEAD`)
- Python version: (`python3 --version`)
- C++ compiler: (`g++ --version` or `clang++ --version`, or "none")
- Rust version (if built from source): (`rustc --version`)
