# SPDX-License-Identifier: MIT OR Apache-2.0
# SPDX-FileCopyrightText: © 2025 Sysand contributors <opensource@sensmetry.com>

from __future__ import annotations

import typing
from pathlib import Path

from . import _sysand_core as sysand_rs
from ._auth import AuthPolicy, Resolution
from ._model import ProjectManifest


def info_path(
    *,
    project_dir: str | Path = ".",
) -> ProjectManifest:
    """Read the manifest of the project in ``project_dir``.

    Args:
        project_dir: The project directory, the one holding its manifest.
            Defaults to the current directory. It is not searched upwards;
            see :func:`root` for that.

    Returns:
        The project's manifest. For a json project, ``kpar_info`` and
        ``kpar_meta`` are populated.

    Raises:
        NotImplementedError: the project is a ``model.toml`` project, which
            is not supported yet.
        RuntimeError: the project is missing or malformed.
    """
    kpar_info, kpar_meta = sysand_rs.do_info_py_path(str(project_dir))
    return ProjectManifest(kpar_info=kpar_info, kpar_meta=kpar_meta)


@typing.overload
def info(
    *,
    path: str | Path = ".",
    iri: str,
    resolution: Resolution | None = None,
    auth: AuthPolicy | None = None,
) -> ProjectManifest: ...


@typing.overload
def info(
    *,
    path: str | Path = ".",
    publisher: str,
    name: str,
    resolution: Resolution | None = None,
    auth: AuthPolicy | None = None,
) -> ProjectManifest: ...


def info(
    *,
    path: str | Path = ".",
    iri: str | None = None,
    publisher: str | None = None,
    name: str | None = None,
    resolution: Resolution | None = None,
    auth: AuthPolicy | None = None,
) -> ProjectManifest:
    """Fetch the manifest of the highest version of a project.

    The project is named one of two ways, and exactly one of them must be
    given:

    ``publisher`` and ``name``
        The project with that publisher and name, resolved as an index
        usage, as ``sysand info <publisher>/<name>`` does. Spell both
        exactly as the project does, or fully normalized
        (``acme-labs``/``my-lib``).

    ``iri``
        The project the IRI identifies, as ``sysand info --iri`` does.

    Resolution starts from ``path``: the projects the
    configuration overrides, local files, the ``.sysand`` environment of the
    enclosing workspace or project, remote URLs, then the indexes.
    ``resolution`` defaults to :class:`Resolution` ``()``: configuration
    files plus the default index. Pass ``Resolution(use_index=False)`` to
    consult no index. ``auth`` defaults to :meth:`AuthPolicy.none`.

    Args:
        path: Where resolution starts. Defaults to the current directory.
        iri: The project's IRI.
        publisher: The project's publisher, given together with ``name``.
        name: The project's name, given together with ``publisher``.
        resolution: Where to look for the project. Defaults to
            :class:`Resolution` ``()``.
        auth: How to authenticate to indexes.

    Returns:
        The highest version's manifest. For a json project, ``kpar_info``
        and ``kpar_meta`` are populated.

    Raises:
        NotImplementedError: the project is a ``model.toml`` project, which
            is not supported yet.
        TypeError: neither form was given, both were, or only one of
            ``publisher`` and ``name`` was.
        ValueError: ``iri`` is not an IRI, or ``publisher`` or ``name`` is not
            spelled as an index usage can spell it.
        NotFoundError: no source knows the project.
        AuthError: an index refused the request (HTTP 401/403).
        IndexProtocolError: an index answered with something malformed.
        ResolutionError: any other resolution failure.
    """
    if resolution is None:
        resolution = Resolution()
    kpar_info, kpar_meta = sysand_rs.do_info_py(
        str(path),
        iri,
        publisher,
        name,
        resolution._spec(),
        auth._spec() if auth is not None else None,
    )
    return ProjectManifest(kpar_info=kpar_info, kpar_meta=kpar_meta)


__all__ = [
    "info",
    "info_path",
]
