# SPDX-License-Identifier: MIT OR Apache-2.0
# SPDX-FileCopyrightText: © 2026 Sysand contributors <opensource@sensmetry.com>

from __future__ import annotations

import typing
from pathlib import Path

from . import _sysand_core as sysand_rs
from ._auth import AuthPolicy, Resolution
from ._model import VersionListing


@typing.overload
def versions(
    *,
    path: str | Path = ".",
    iri: str,
    resolution: Resolution | None = None,
    auth: AuthPolicy | None = None,
) -> VersionListing: ...


@typing.overload
def versions(
    *,
    path: str | Path = ".",
    publisher: str,
    name: str,
    resolution: Resolution | None = None,
    auth: AuthPolicy | None = None,
) -> VersionListing: ...


def versions(
    *,
    path: str | Path = ".",
    iri: str | None = None,
    publisher: str | None = None,
    name: str | None = None,
    resolution: Resolution | None = None,
    auth: AuthPolicy | None = None,
) -> VersionListing:
    """List the published versions of a project.

    The project is named as :func:`info` names it: by ``publisher`` and
    ``name``, resolved as an index usage, or by ``iri``. The resolution is
    the same as :func:`info`'s, but collects every candidate's version. Over
    an index this costs one ``versions.json`` request per index.

    ``resolution`` defaults to :class:`Resolution` ``()``, i.e. the CLI's
    behaviour: configuration files plus the default index. Pass an explicit
    :class:`Resolution` to control which indexes are consulted. ``auth``
    defaults to :meth:`AuthPolicy.none`.

    Args:
        path: Where resolution starts. Defaults to the current directory.
        iri: The project's IRI.
        publisher: The project's publisher, given together with ``name``.
        name: The project's name, given together with ``publisher``.
        resolution: Where to look for the project.
        auth: How to authenticate to indexes.

    Returns:
        The versions found, highest first, and the version strings that
        were ignored for not being semver.

    Raises:
        TypeError: neither form was given, both were, or only one of
            ``publisher`` and ``name`` was.
        ValueError: ``iri`` is not an IRI, or ``publisher`` or ``name`` is not
            spelled as an index usage can spell it.
        NotFoundError: no configured source knows the project.
        AuthError: an index refused the request (HTTP 401/403).
        IndexProtocolError: an index answered with something malformed.
        ResolutionError: any other resolution failure.
    """
    if resolution is None:
        resolution = Resolution()
    identifier, found, ignored = sysand_rs.do_versions_py(
        str(path),
        iri,
        publisher,
        name,
        resolution._spec(),
        auth._spec() if auth is not None else None,
    )
    return VersionListing(iri=identifier, versions=list(found), ignored=list(ignored))


__all__ = ["versions"]
