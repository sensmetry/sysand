# SPDX-License-Identifier: MIT OR Apache-2.0
# SPDX-FileCopyrightText: © 2026 Sysand contributors <opensource@sensmetry.com>

from __future__ import annotations

from pathlib import Path

from . import _sysand_core as sysand_rs
from ._model import CompressionMethod


def build(
    *,
    output_path: str | Path,
    project_dir: str | Path,
    compression: CompressionMethod | None = None,
    allow_path_usage: bool = False,
) -> None:
    """Build a KerML Project Archive (KPAR) of the project in
    ``project_dir``.

    Args:
        output_path: The KPAR file to write.
        project_dir: The project directory, the one holding its manifest. A
            directory inside a project, or a workspace root, is refused.
        compression: How to compress the archive's entries. Defaults to
            :attr:`CompressionMethod.DEFLATED`.
        allow_path_usage: Build even if the project has a ``file://`` usage.
            As with ``sysand build``, such a project is refused by default,
            since the usage holds an absolute path and does not work on
            another machine.
    """
    comp = None if compression is None else compression.name
    sysand_rs.do_build_py(str(output_path), str(project_dir), comp, allow_path_usage)


__all__ = [
    "build",
]
