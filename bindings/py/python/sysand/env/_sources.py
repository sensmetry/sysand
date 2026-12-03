# SPDX-License-Identifier: MIT OR Apache-2.0
# SPDX-FileCopyrightText: © 2025-2026 Sysand contributors <opensource@sensmetry.com>

from __future__ import annotations

import typing
from pathlib import Path

from .. import _sysand_core as sysand_rs
from .._model import Dependencies


@typing.overload
def sources(
    *,
    env_path: str | Path,
    iri: str,
    version: str | None = None,
    include_own: bool = True,
    dependencies: Dependencies = Dependencies.DEPS,
) -> list[Path]: ...


@typing.overload
def sources(
    *,
    env_path: str | Path,
    publisher: str,
    name: str,
    version: str | None = None,
    include_own: bool = True,
    dependencies: Dependencies = Dependencies.DEPS,
) -> list[Path]: ...


def sources(
    *,
    env_path: str | Path,
    iri: str | None = None,
    publisher: str | None = None,
    name: str | None = None,
    version: str | None = None,
    include_own: bool = True,
    dependencies: Dependencies = Dependencies.DEPS,
) -> list[Path]:
    """List the source files of an (already installed) project in an environment.

    The project is named one of two ways, and exactly one of them must be
    given, as ``sysand env sources`` takes them:

    ``publisher`` and ``name``
        The installed project with that publisher and name, whatever IRI it
        is installed under. Spell both exactly as the project does, or
        normalized: lowercase, with each run of spaces and punctuation
        replaced by ``-``. When more than one installed project matches,
        the one spelled exactly so is used.

    ``iri``
        The project installed under that IRI.

    By default, as with ``sysand env sources``, the project's own sources are
    listed, followed by those of its dependencies other than the standard
    libraries. ``include_own=False`` excludes the project's own sources, and
    ``dependencies`` selects which dependency sources to add. Every
    combination of ``include_own`` and ``dependencies`` is valid.

    Args:
        env_path: Path to the environment in which the project is installed.
        iri: IRI of the installed project.
        publisher: Publisher of the installed project, given together with
            ``name``.
        name: Name of the installed project, given together with
            ``publisher``.
        version: Version constraint selecting which installed project to use.
            Defaults to the first matching candidate.
        include_own: Include the project's own sources.
        dependencies: Which dependency sources to list (see :class:`Dependencies`).
            Defaults to :attr:`Dependencies.DEPS` (dependencies, without the
            standard libraries).

    Returns:
        The source file paths as a list of :class:`~pathlib.Path`.

    Raises:
        TypeError: neither form was given, both were, or only one of
            ``publisher`` and ``name`` was.
        ValueError: ``iri`` is not an IRI, ``publisher`` or ``name`` is not
            valid, ``version`` is not a semver requirement, or ``publisher``
            and ``name`` match more than one installed project and spell
            none of them exactly.
        NotFoundError: no installed version of the project (matching
            ``version``) is in the environment.
        EnvError: the environment is missing, unreadable or malformed, or
            the installed project or its dependencies are (the environment
            may need a :func:`~sysand.sync`).
    """
    return sysand_rs.do_sources_env_py(  # type: ignore
        str(env_path),
        iri,
        publisher,
        name,
        version,
        include_own,
        dependencies.name,
    )


__all__ = [
    "sources",
]
