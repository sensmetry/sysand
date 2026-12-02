# SPDX-License-Identifier: MIT OR Apache-2.0
# SPDX-FileCopyrightText: © 2025 Sysand contributors <opensource@sensmetry.com>

from __future__ import annotations

from pathlib import Path

from . import _sysand_core as sysand_rs


def exclude(
    *,
    project_dir: Path | str,
    src_path: str | Path,
) -> None:
    """Exclude a source file from the project in ``project_dir``: from the
    ``.meta.json`` of a json project, or from the ``sources`` of a
    ``model.toml`` project. A Syside-metamodel project lists no ``sources``
    and is refused.

    Args:
        project_dir: The project directory, the one holding its manifest. A
            directory inside a project is refused.
        src_path: The file to exclude, relative to ``project_dir``, with
            ``/`` as separator. It is not normalized.
    """
    sysand_rs.do_exclude_py(str(project_dir), str(src_path))


__all__ = ["exclude"]
