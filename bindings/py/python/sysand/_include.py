# SPDX-License-Identifier: MIT OR Apache-2.0
# SPDX-FileCopyrightText: © 2025 Sysand contributors <opensource@sensmetry.com>

from __future__ import annotations

from pathlib import Path

from . import _sysand_core as sysand_rs


def include(
    *,
    project_dir: str | Path,
    src_path: str | Path,
    compute_checksum: bool = False,
    index_symbols: bool = True,
) -> None:
    """Include a source file in the project in ``project_dir``.

    A json project records the file in its ``.meta.json``, with its
    top-level symbols (with ``index_symbols``) and its checksum (with
    ``compute_checksum``). Including a file that is already included updates
    that metadata, which is not updated automatically when the file changes.
    The file's language is chosen by its extension, so with ``index_symbols``
    a file that is neither ``.sysml`` nor ``.kerml`` is refused.

    A ``model.toml`` project appends the path to its ``sources``. Its symbols
    and checksums are computed when the KPAR is built, so
    ``compute_checksum=True`` and ``index_symbols=False`` are refused for it.
    A Syside-metamodel project lists no ``sources`` and is refused.

    Args:
        project_dir: The project directory, the one holding its manifest. A
            directory inside a project is refused.
        src_path: The file to include, relative to ``project_dir``, with
            ``/`` as separator. It is not normalized.
        compute_checksum: Record the file's current SHA256 checksum.
        index_symbols: Add the file's top-level symbols to the index,
            replacing any it contributed before.
    """
    sysand_rs.do_include_py(
        str(project_dir), str(src_path), compute_checksum, index_symbols
    )


__all__ = ["include"]
